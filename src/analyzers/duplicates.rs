//! Code clone/duplicate detection by the exact Jaccard similarity of shingles.
//!
//! Each fragment is a multiset of token shingles. A prefix filter gives each
//! pair that can be at the similarity threshold, and the exact Jaccard
//! similarity decides. The search does not miss a pair at the threshold.
//!
//! # References
//!
//! - Broder, A.Z. (1997) "On the Resemblance and Containment of Documents"
//!   SEQUENCES '97 (shingles and the Jaccard similarity)
//! - Bayardo, R.J., Ma, Y., Srikant, R. (2007) "Scaling Up All Pairs
//!   Similarity Search", WWW '07 (the prefix filter)
//!
//! # Configuration
//!
//! Default: 5-token shingles, and the similarity threshold of `[duplicates]`
//! in the configuration (0.9).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::core::{
    is_test_file, percentile, AnalysisContext, Analyzer as AnalyzerTrait, Language, Result,
    RowFilter,
};
use crate::index::test_code::test_ranges_of_tree;
use crate::parser::{
    function_body_byte_range, get_function_node_types, walk_preorder, ParseResult,
    Parser as TreeSitterParser, Walk,
};

/// Clone type classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneType {
    /// Exact clones (whitespace only differs)
    Type1,
    /// Parametric clones (identifiers/literals differ)
    Type2,
    /// Structural clones (statements added/removed)
    Type3,
}

impl CloneType {
    /// The type of the fragments: `Type1` when their text without whitespace
    /// and comments is equal, `Type2` when it is equal after the
    /// normalization of identifiers and literals, and `Type3` for the rest.
    fn of(fragments: &[&CodeFragment]) -> Self {
        let all_equal = |key: fn(&CodeFragment) -> u64| {
            fragments
                .windows(2)
                .all(|pair| key(pair[0]) == key(pair[1]))
        };
        if all_equal(|fragment| fragment.exact_hash) {
            CloneType::Type1
        } else if all_equal(|fragment| fragment.normalized_hash) {
            CloneType::Type2
        } else {
            CloneType::Type3
        }
    }
}

/// Configuration for duplicate detection.
#[derive(Debug, Clone)]
pub struct Config {
    pub min_tokens: usize,
    pub similarity_threshold: f64,
    pub shingle_size: usize,
    pub normalize_identifiers: bool,
    pub normalize_literals: bool,
    pub ignore_comments: bool,
    pub min_group_size: usize,
    /// Exclude test code from duplication detection: whole test files
    /// (`is_test_file`) and, for Rust, fragments inside `#[cfg(test)]`
    /// modules. Defaults to true since repetitive test setup is expected
    /// and low-value to flag as duplication.
    pub exclude_tests: bool,
    /// DEPRECATED(remove-in: 6.0): no replacement. The exact search does not
    /// use MinHash, so it ignores this field.
    #[deprecated(
        since = "5.2.0",
        note = "ignored: clone search is exact and does not use MinHash"
    )]
    pub num_hash_functions: usize,
    /// DEPRECATED(remove-in: 6.0): no replacement. Ignored.
    #[deprecated(
        since = "5.2.0",
        note = "ignored: clone search is exact and does not use LSH bands"
    )]
    pub num_bands: usize,
    /// DEPRECATED(remove-in: 6.0): no replacement. Ignored.
    #[deprecated(
        since = "5.2.0",
        note = "ignored: clone search is exact and does not use LSH bands"
    )]
    pub rows_per_band: usize,
}

impl Default for Config {
    #[allow(deprecated)]
    fn default() -> Self {
        let configured = crate::config::DuplicatesConfig::default();
        Self {
            min_tokens: configured.min_tokens,
            similarity_threshold: configured.min_similarity,
            shingle_size: 5,
            normalize_identifiers: true,
            normalize_literals: true,
            ignore_comments: true,
            min_group_size: 2,
            exclude_tests: true,
            num_hash_functions: 200,
            num_bands: 20,
            rows_per_band: 10,
        }
    }
}

/// Duplicates analyzer: exact Jaccard similarity of shingles.
pub struct Analyzer {
    config: Config,
    max_file_size: usize,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            config: Config::default(),
            max_file_size: 0, // No limit
        }
    }

    /// The analyzer of `[duplicates]` and `exclude_tests` of the configuration.
    /// Each command that finds clones uses it, so all of them agree: `clones`,
    /// `defect`, `score`, `all`, and `report`.
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self::new()
            .with_min_tokens(config.duplicates.min_tokens)
            .with_similarity_threshold(config.duplicates.min_similarity)
            .with_exclude_tests(config.exclude_tests)
    }

    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn with_min_tokens(mut self, min_tokens: usize) -> Self {
        self.config.min_tokens = min_tokens;
        self
    }

    pub fn with_similarity_threshold(mut self, threshold: f64) -> Self {
        self.config.similarity_threshold = threshold;
        self
    }

    pub fn with_max_file_size(mut self, max_size: usize) -> Self {
        self.max_file_size = max_size;
        self
    }

    pub fn with_exclude_tests(mut self, exclude_tests: bool) -> Self {
        self.config.exclude_tests = exclude_tests;
        self
    }

    /// Extract code fragments from file content.
    #[cfg(test)]
    fn extract_fragments(&self, path: &str, content: &[u8]) -> Vec<CodeFragment> {
        self.fragments_of(path, content, parse_file(path, content).as_ref())
    }

    /// The fragments of a file. A file without a tree has no functions.
    fn fragments_of(
        &self,
        path: &str,
        content: &[u8],
        parsed: Option<&ParseResult>,
    ) -> Vec<CodeFragment> {
        let content_str = match std::str::from_utf8(content) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        let comments = match parsed {
            _ if !self.config.ignore_comments => CommentSyntax::default(),
            Some(parsed) => CommentSyntax::of(parsed.language),
            None => CommentSyntax::SLASHES,
        };

        let mut fragments = Vec::new();
        let mut excluded_as_test = false;
        if let Some(parsed) = parsed {
            let mut functions = Vec::new();
            let file = Block { byte: 0, row: 0 };
            file.functions(
                parsed.root_node(),
                content,
                parsed.language,
                MAX_MACRO_DEPTH,
                &mut functions,
            );
            functions.sort_by_key(|function| function.bytes.start);
            for function in functions {
                if self.config.exclude_tests && function.is_test {
                    excluded_as_test = true;
                    continue;
                }
                fragments.extend(self.create_fragment(
                    path,
                    function.rows.0,
                    function.rows.1,
                    &content_str[function.bytes],
                    comments,
                ));
            }
        }

        // The whole file is one fragment when no function has enough tokens,
        // so the copy of a file with only small functions is a clone. The
        // whole file also has the test code, so a file with excluded test
        // code has no such fragment.
        if fragments.is_empty() && !excluded_as_test {
            let last_line = content_str.lines().count().saturating_sub(1);
            fragments.extend(self.create_fragment(path, 0, last_line, content_str, comments));
        }

        fragments
    }

    /// Create a code fragment from its text if it has enough tokens. The lines
    /// start at 0.
    fn create_fragment(
        &self,
        path: &str,
        start_line: usize,
        end_line: usize,
        text: &str,
        comments: CommentSyntax,
    ) -> Option<CodeFragment> {
        let tokens = tokenize(text, comments);

        // Normalize tokens with a FRESH identifier map for each fragment.
        // This ensures structurally identical code in different files produces
        // identical token sequences, enabling proper similarity detection.
        let normalized_tokens = normalize_tokens_fresh(&tokens, &self.config);

        // Check minimum token count
        if normalized_tokens.len() < self.config.min_tokens {
            return None;
        }

        Some(CodeFragment {
            id: 0, // Set later
            file: path.to_string(),
            start_line: (start_line + 1) as u32,
            end_line: (end_line + 1) as u32,
            shingles: generate_k_shingles(&normalized_tokens, self.config.shingle_size),
            exact_hash: hash_tokens(&tokens),
            normalized_hash: hash_tokens(&normalized_tokens),
            tokens: normalized_tokens,
        })
    }

    /// Find each pair of fragments whose exact Jaccard similarity is at the
    /// threshold, with the prefix filter of Bayardo, Ma, and Srikant (2007).
    ///
    /// Each set is put in one global sequence, from the rarest shingle to the
    /// most frequent one. If `J(x, y) >= t`, then `|x ∩ y| >= ceil(t * |x|)`,
    /// so the first `|x| - ceil(t * |x|) + 1` shingles of `x` and of `y` have
    /// a shingle in common. Each pair with this property is a candidate, and
    /// the exact similarity decides. No pair at the threshold is missed.
    fn find_clone_pairs(&self, fragments: &[CodeFragment]) -> Vec<ClonePair> {
        // No similarity is more than 1, so a threshold above 1 finds no pair.
        let threshold = self.config.similarity_threshold.max(0.0);
        if threshold == 0.0 {
            // Each pair is a clone, also a pair with no shingle in common.
            let mut pairs = Vec::new();
            for idx_b in 0..fragments.len() {
                for idx_a in 0..idx_b {
                    if !overlapping(&fragments[idx_a], &fragments[idx_b]) {
                        pairs.push(ClonePair { idx_a, idx_b });
                    }
                }
            }
            return pairs;
        }

        let mut frequency: HashMap<u64, u32> = HashMap::new();
        for fragment in fragments {
            for &shingle in &fragment.shingles {
                *frequency.entry(shingle).or_default() += 1;
            }
        }
        let prefixes: Vec<Vec<u64>> = fragments
            .par_iter()
            .map(|fragment| {
                let mut ordered = fragment.shingles.clone();
                ordered.sort_unstable_by_key(|shingle| (frequency[shingle], *shingle));
                // The small subtraction keeps a product such as 0.7 * 10 = 7.000000000000001
                // from a ceiling of 8, which would make the prefix too short.
                let required = (threshold * ordered.len() as f64 - 1e-9).ceil().max(0.0) as usize;
                let length = (ordered.len() + 1).saturating_sub(required.max(1));
                ordered.truncate(length.min(ordered.len()));
                ordered
            })
            .collect();

        let mut index: HashMap<u64, Vec<usize>> = HashMap::new();
        for (fragment_index, prefix) in prefixes.iter().enumerate() {
            for &shingle in prefix {
                index.entry(shingle).or_default().push(fragment_index);
            }
        }

        let mut pairs: Vec<ClonePair> = prefixes
            .par_iter()
            .enumerate()
            .flat_map_iter(|(idx_b, prefix)| {
                let mut candidates: Vec<usize> = prefix
                    .iter()
                    .flat_map(|shingle| index[shingle].iter().copied())
                    .filter(|&idx_a| idx_a < idx_b)
                    .collect();
                candidates.sort_unstable();
                candidates.dedup();
                candidates.into_iter().filter_map(move |idx_a| {
                    let frag_a = &fragments[idx_a];
                    let frag_b = &fragments[idx_b];
                    let similarity = exact_jaccard(&frag_a.shingles, &frag_b.shingles);
                    (!overlapping(frag_a, frag_b) && similarity >= threshold)
                        .then_some(ClonePair { idx_a, idx_b })
                })
            })
            .collect();
        pairs.sort_unstable_by_key(|pair| (pair.idx_a, pair.idx_b));
        pairs
    }

    /// Group clone pairs using Union-Find algorithm. Each group comes with
    /// the indices of its fragments.
    fn group_clones(
        &self,
        fragments: &[CodeFragment],
        pairs: &[ClonePair],
    ) -> Vec<(CloneGroup, Vec<usize>)> {
        if pairs.is_empty() {
            return Vec::new();
        }

        // Initialize Union-Find
        let mut parent: Vec<usize> = (0..fragments.len()).collect();
        let mut sizes = vec![1usize; fragments.len()];

        fn find(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }

        fn union(parent: &mut [usize], sizes: &mut [usize], x: usize, y: usize) {
            let mut px = find(parent, x);
            let mut py = find(parent, y);
            if px == py {
                return;
            }
            if sizes[px] < sizes[py] {
                std::mem::swap(&mut px, &mut py);
            }
            parent[py] = px;
            sizes[px] += sizes[py];
        }

        // Union all clone pairs
        for pair in pairs {
            union(&mut parent, &mut sizes, pair.idx_a, pair.idx_b);
        }

        // Group fragments by their root
        let mut group_map: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..fragments.len() {
            let root = find(&mut parent, i);
            group_map.entry(root).or_default().push(i);
        }

        // Convert to CloneGroup
        let mut groups = Vec::new();
        let mut group_id = 0u64;

        // The sequence of the map is different in each run. Each list has its
        // members in ascending sequence, thus the first member gives a stable
        // sequence of the groups and of their identifiers.
        let mut member_lists: Vec<&Vec<usize>> = group_map.values().collect();
        member_lists.sort_by_key(|members| members.first().copied());

        for member_indices in member_lists {
            if member_indices.len() < self.config.min_group_size {
                continue;
            }

            group_id += 1;
            let mut instances = Vec::new();
            let mut total_lines = 0;
            let mut total_tokens = 0;

            for &idx in member_indices {
                let frag = &fragments[idx];
                let lines = (frag.end_line - frag.start_line + 1) as usize;
                instances.push(CloneInstance {
                    file: frag.file.clone(),
                    start_line: frag.start_line,
                    end_line: frag.end_line,
                    lines,
                    normalized_hash: frag.normalized_hash,
                    similarity: 1.0,
                });
                total_lines += lines;
                total_tokens += frag.tokens.len();
            }

            // The mean of the exact similarity of each pair of members.
            let mut similarity_sum = 0.0;
            let mut similarity_count = 0usize;
            for (position, &left) in member_indices.iter().enumerate() {
                for &right in &member_indices[position + 1..] {
                    similarity_sum +=
                        exact_jaccard(&fragments[left].shingles, &fragments[right].shingles);
                    similarity_count += 1;
                }
            }

            groups.push((
                CloneGroup {
                    id: group_id,
                    clone_type: CloneType::of(
                        &member_indices
                            .iter()
                            .map(|&index| &fragments[index])
                            .collect::<Vec<_>>(),
                    ),
                    instances,
                    total_lines,
                    total_tokens,
                    // A group of one fragment (`min_group_size` 1) has no pair.
                    average_similarity: if similarity_count == 0 {
                        1.0
                    } else {
                        similarity_sum / similarity_count as f64
                    },
                },
                member_indices.clone(),
            ));
        }

        groups
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "duplicates"
    }

    fn description(&self) -> &'static str {
        "Find duplicated code (Type 1, 2, 3 clones) by the exact Jaccard similarity of shingles"
    }

    /// A clone is a row when one of its two sides is in a selected file. The
    /// lines, the ratio, and the hotspots are for the selected files only.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis
                .clones
                .retain(|row| selection.contains(&row.file_a) || selection.contains(&row.file_b));
            analysis.groups.retain(|group| {
                group
                    .instances
                    .iter()
                    .any(|instance| selection.contains(&instance.file))
            });
            analysis
                .lines_of_file
                .retain(|file, _| selection.contains(file));
            analysis.total_files_scanned = analysis.lines_of_file.len();
            analysis.summary =
                summarize(&analysis.clones, &analysis.groups, &analysis.lines_of_file);
        })
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        // Extract fragments from all files in parallel
        let max_file_size = self.max_file_size;
        let exclude_tests = self.config.exclude_tests;
        let files: Vec<(String, Vec<CodeFragment>)> = ctx
            .files
            .files()
            .par_iter()
            .filter_map(|path| {
                // Skip whole test files (mirrors cohesion.rs's skip_test_files).
                if exclude_tests && is_test_file(path) {
                    return None;
                }
                let content = ctx.read_file(path).ok()?;
                if max_file_size > 0 && content.len() > max_file_size {
                    return None;
                }
                let file = path.to_string_lossy().into_owned();
                let parsed = parse_file(&file, &content);
                if let Some(parsed) = &parsed {
                    ctx.note_tree(path, parsed);
                }
                let fragments = self.fragments_of(&file, &content, parsed.as_ref());
                Some((file, fragments))
            })
            .collect();
        let mut lines_of_file: HashMap<String, usize> = HashMap::new();
        let mut all_fragments: Vec<CodeFragment> = Vec::new();
        for (file, fragments) in files {
            let lines = fragments
                .iter()
                .map(|fragment| (fragment.end_line - fragment.start_line + 1) as usize)
                .sum();
            lines_of_file.insert(file, lines);
            all_fragments.extend(fragments);
        }

        // Sort by file path then line number for deterministic output
        all_fragments.sort_by(|a, b| a.file.cmp(&b.file).then(a.start_line.cmp(&b.start_line)));

        // Assign sequential IDs
        for (i, fragment) in all_fragments.iter_mut().enumerate() {
            fragment.id = i as u64;
        }

        let clone_pairs = self.find_clone_pairs(&all_fragments);

        // Group clones using Union-Find
        let grouped = self.group_clones(&all_fragments, &clone_pairs);

        // The clones are the pairs that the search verified. A group can join
        // two fragments through a third one, and such a pair is not a clone.
        let verified: HashSet<(usize, usize)> = clone_pairs
            .iter()
            .map(|pair| (pair.idx_a, pair.idx_b))
            .collect();
        let mut clones = Vec::new();
        for (group, members) in &grouped {
            for i in 0..group.instances.len() {
                for j in (i + 1)..group.instances.len() {
                    let inst_a = &group.instances[i];
                    let inst_b = &group.instances[j];
                    let (left, right) = (members[i].min(members[j]), members[i].max(members[j]));
                    if !verified.contains(&(left, right)) {
                        continue;
                    }
                    let (frag_a, frag_b) = (&all_fragments[members[i]], &all_fragments[members[j]]);
                    let similarity = exact_jaccard(&frag_a.shingles, &frag_b.shingles);

                    let clone = Clone {
                        clone_type: CloneType::of(&[frag_a, frag_b]),
                        similarity,
                        file_a: inst_a.file.clone(),
                        file_b: inst_b.file.clone(),
                        start_line_a: inst_a.start_line,
                        end_line_a: inst_a.end_line,
                        start_line_b: inst_b.start_line,
                        end_line_b: inst_b.end_line,
                        lines_a: inst_a.lines,
                        lines_b: inst_b.lines,
                        group_id: group.id,
                    };

                    clones.push(clone);
                }
            }
        }

        rank_clones(&mut clones);

        let groups: Vec<CloneGroup> = grouped.into_iter().map(|(group, _)| group).collect();
        Ok(Analysis {
            summary: summarize(&clones, &groups, &lines_of_file),
            clones,
            groups,
            total_files_scanned: lines_of_file.len(),
            min_lines: self.config.min_tokens / 8,
            threshold: self.config.similarity_threshold,
            lines_of_file,
        })
    }
}

/// The tree of a file. `None` for a file without a language, or for a content
/// that does not parse.
fn parse_file(path: &str, content: &[u8]) -> Option<ParseResult> {
    let path = Path::new(path);
    let language = Language::detect(path)?;
    TreeSitterParser::new().parse(content, language, path).ok()
}

/// The numbers of the clones, and of the lines of the files in `lines_of_file`.
/// The clones are in rank order.
fn summarize(
    clones: &[Clone],
    groups: &[CloneGroup],
    lines_of_file: &HashMap<String, usize>,
) -> AnalysisSummary {
    let mut summary = AnalysisSummary {
        total_groups: groups.len(),
        ..Default::default()
    };

    // Each instance is duplicated code. Count its lines one time.
    let mut seen_ranges: HashSet<(&str, u32, u32)> = HashSet::new();
    for instance in groups.iter().flat_map(|group| &group.instances) {
        let range = (
            instance.file.as_str(),
            instance.start_line,
            instance.end_line,
        );
        if lines_of_file.contains_key(&instance.file) && seen_ranges.insert(range) {
            summary.duplicated_lines += instance.lines;
        }
    }

    for clone in clones {
        summary.add_clone_stats(clone);
    }
    if !clones.is_empty() {
        let mut similarities: Vec<f64> = clones.iter().map(|c| c.similarity).collect();
        summary.avg_similarity = similarities.iter().sum::<f64>() / similarities.len() as f64;

        similarities.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        summary.p50_similarity = percentile(&similarities, 50.0);
        summary.p95_similarity = percentile(&similarities, 95.0);
    }

    summary.total_lines = lines_of_file.values().sum();
    if summary.total_lines > 0 {
        let ratio = summary.duplicated_lines as f64 / summary.total_lines as f64;
        summary.duplication_ratio = ratio.min(1.0);
    }
    summary.hotspots = compute_hotspots(groups, lines_of_file);
    summary
}

/// The files with the most duplicated lines. `lines_of_file` has the files that
/// count.
fn compute_hotspots(groups: &[CloneGroup], lines_of_file: &HashMap<String, usize>) -> Vec<Hotspot> {
    let mut file_stats: HashMap<String, (usize, HashSet<u64>)> = HashMap::new();

    for group in groups {
        let counted = group.instances.iter();
        for inst in counted.filter(|inst| lines_of_file.contains_key(&inst.file)) {
            let entry = file_stats.entry(inst.file.clone()).or_default();
            entry.0 += inst.lines;
            entry.1.insert(group.id);
        }
    }

    let mut hotspots: Vec<Hotspot> = file_stats
        .into_iter()
        .map(|(file, (lines, groups_set))| {
            let severity = (lines as f64 + 1.0).ln() * (groups_set.len() as f64).sqrt();
            Hotspot {
                file,
                duplicate_lines: lines,
                clone_group_count: groups_set.len(),
                severity,
            }
        })
        .collect();

    // The file breaks a tie. Without it, the sequence of equal severities
    // comes from a hash map and is different in each run.
    hotspots.sort_by(|a, b| {
        b.severity
            .partial_cmp(&a.severity)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.file.cmp(&b.file))
    });

    if hotspots.len() > 10 {
        hotspots.truncate(10);
    }

    hotspots
}

/// Internal code fragment representation.
struct CodeFragment {
    id: u64,
    file: String,
    start_line: u32,
    end_line: u32,
    tokens: Vec<String>,
    /// The sorted multiset of shingles. See `generate_k_shingles`.
    shingles: Vec<u64>,
    /// The hash of the tokens before the normalization of identifiers and
    /// literals.
    exact_hash: u64,
    normalized_hash: u64,
}

/// Internal clone pair representation.
struct ClonePair {
    idx_a: usize,
    idx_b: usize,
}

/// Puts the pair with the highest similarity first. Of two pairs with the
/// same similarity, the one with more lines is first. The places break a tie.
fn rank_clones(clones: &mut [Clone]) {
    clones.sort_by(|a, b| {
        b.similarity
            .total_cmp(&a.similarity)
            .then_with(|| (b.lines_a + b.lines_b).cmp(&(a.lines_a + a.lines_b)))
            .then_with(|| a.file_a.cmp(&b.file_a))
            .then_with(|| a.start_line_a.cmp(&b.start_line_a))
            .then_with(|| a.file_b.cmp(&b.file_b))
            .then_with(|| a.start_line_b.cmp(&b.start_line_b))
    });
}

// Output types

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub clones: Vec<Clone>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub groups: Vec<CloneGroup>,
    pub summary: AnalysisSummary,
    pub total_files_scanned: usize,
    pub min_lines: usize,
    pub threshold: f64,
    /// Each file that the analyzer read, with the number of lines of its
    /// functions. Only the row filter needs it.
    #[serde(skip)]
    pub lines_of_file: HashMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clone {
    pub clone_type: CloneType,
    pub similarity: f64,
    pub file_a: String,
    pub file_b: String,
    pub start_line_a: u32,
    pub end_line_a: u32,
    pub start_line_b: u32,
    pub end_line_b: u32,
    pub lines_a: usize,
    pub lines_b: usize,
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub group_id: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneGroup {
    pub id: u64,
    pub clone_type: CloneType,
    pub instances: Vec<CloneInstance>,
    pub total_lines: usize,
    pub total_tokens: usize,
    pub average_similarity: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneInstance {
    pub file: String,
    pub start_line: u32,
    pub end_line: u32,
    pub lines: usize,
    pub normalized_hash: u64,
    pub similarity: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    pub total_clones: usize,
    pub total_groups: usize,
    pub type1_count: usize,
    pub type2_count: usize,
    pub type3_count: usize,
    pub duplicated_lines: usize,
    pub total_lines: usize,
    pub duplication_ratio: f64,
    #[serde(skip_serializing_if = "HashMap::is_empty", default)]
    pub file_occurrences: HashMap<String, usize>,
    pub avg_similarity: f64,
    pub p50_similarity: f64,
    pub p95_similarity: f64,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub hotspots: Vec<Hotspot>,
}

impl AnalysisSummary {
    /// Add clone statistics (file occurrences and type counts).
    /// Note: duplicated_lines is calculated separately from unique group instances.
    fn add_clone_stats(&mut self, clone: &Clone) {
        self.total_clones += 1;
        *self
            .file_occurrences
            .entry(clone.file_a.clone())
            .or_default() += 1;
        if clone.file_a != clone.file_b {
            *self
                .file_occurrences
                .entry(clone.file_b.clone())
                .or_default() += 1;
        }

        match clone.clone_type {
            CloneType::Type1 => self.type1_count += 1,
            CloneType::Type2 => self.type2_count += 1,
            CloneType::Type3 => self.type3_count += 1,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hotspot {
    pub file: String,
    pub duplicate_lines: usize,
    pub clone_group_count: usize,
    pub severity: f64,
}

// Helper functions

/// The functions of a tree that no other function contains, in the order of
/// the source. Two fragments of a file thus have no lines of code in common.
///
/// A JavaScript function that the source calls where it defines it is a
/// module scope. The functions in it are the fragments, or the scope itself
/// when it has no function.
fn outermost_functions(root: Node<'_>, language: Language) -> Vec<Node<'_>> {
    let kinds = get_function_node_types(language);
    let mut functions: Vec<Node<'_>> = Vec::new();
    let mut scopes: Vec<Node<'_>> = Vec::new();
    // The node ids of the functions that a call has as its callee.
    let mut called: HashSet<usize> = HashSet::new();
    walk_preorder(root, |node| {
        if node.kind() == "call_expression" {
            called.extend(called_function_value(node).map(|function| function.id()));
        }
        if !kinds.contains(&node.kind()) || function_body_byte_range(&node).is_none() {
            return Walk::Children;
        }
        if called.contains(&node.id()) {
            scopes.push(node);
            return Walk::Children;
        }
        functions.push(node);
        Walk::SkipChildren
    });

    let starts: Vec<usize> = functions.iter().map(Node::start_byte).collect();
    let mut covered = 0;
    for scope in scopes {
        let next = starts.partition_point(|start| *start < scope.start_byte());
        let has_function = starts
            .get(next)
            .is_some_and(|start| *start < scope.end_byte());
        if !has_function && scope.start_byte() >= covered {
            covered = scope.end_byte();
            functions.push(scope);
        }
    }
    functions.sort_by_key(Node::start_byte);
    functions
}

/// The number of macro calls and of blocks in them that the search for Rust
/// functions goes into. It limits the time for generated code.
const MAX_MACRO_DEPTH: usize = 8;

/// The place of a function in its file.
struct FunctionPlace {
    bytes: Range<usize>,
    /// The first row and the last row. Rows start at 0.
    rows: (usize, usize),
    /// A Rust `#[cfg(test)]` or `#[test]` has the function.
    is_test: bool,
}

/// The place in the file where a text starts that omen parses alone.
#[derive(Clone, Copy)]
struct Block {
    byte: usize,
    row: usize,
}

impl Block {
    /// Adds the outermost functions of the tree. `text` is the text of the
    /// tree. For Rust, the functions in the braces of a macro call are also
    /// functions of the file, as in `cfg_net! { impl A { fn run() {} } }`.
    fn functions(
        self,
        root: Node<'_>,
        text: &[u8],
        language: Language,
        depth: usize,
        found: &mut Vec<FunctionPlace>,
    ) {
        let is_rust = language == Language::Rust;
        let test_ranges = if is_rust {
            test_ranges_of_tree(root, text, language)
        } else {
            Vec::new()
        };
        let is_test = |byte: usize| test_ranges.iter().any(|range| range.contains(&byte));
        let functions = outermost_functions(root, language);
        if is_rust && depth > 0 {
            for macro_body in macro_bodies(root, &functions) {
                let first = found.len();
                self.functions_of_macro(macro_body, text, depth, found);
                if is_test(macro_body.start_byte()) {
                    for function in &mut found[first..] {
                        function.is_test = true;
                    }
                }
            }
        }
        found.extend(functions.iter().map(|function| {
            let bytes = function.byte_range();
            FunctionPlace {
                is_test: is_test(bytes.start),
                bytes: self.byte + bytes.start..self.byte + bytes.end,
                rows: (
                    self.row + function.start_position().row,
                    self.row + function.end_position().row,
                ),
            }
        }));
    }

    /// Adds the functions in the braces of a macro call. The grammar gives
    /// only tokens for them, so omen parses the text between the braces. If
    /// that text is not Rust, as `if #[cfg(unix)] { ... }` in `cfg_if!`, omen
    /// tries each pair of braces directly in it.
    fn functions_of_macro(
        self,
        body: Node<'_>,
        text: &[u8],
        depth: usize,
        found: &mut Vec<FunctionPlace>,
    ) {
        let bytes = body.byte_range();
        if depth == 0
            || !(text[bytes.clone()].starts_with(b"{") && text[bytes.clone()].ends_with(b"}"))
        {
            return;
        }
        let inner = &text[bytes.start + 1..bytes.end - 1];
        let Ok(parsed) = TreeSitterParser::new().parse(inner, Language::Rust, Path::new("")) else {
            return;
        };
        if !parsed.root_node().has_error() {
            let block = Block {
                byte: self.byte + bytes.start + 1,
                row: self.row + body.start_position().row,
            };
            block.functions(parsed.root_node(), inner, Language::Rust, depth - 1, found);
            return;
        }
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            if child.kind() == "token_tree" {
                self.functions_of_macro(child, text, depth - 1, found);
            }
        }
    }
}

/// The tokens of each Rust macro call that is not in one of the functions,
/// which are in the order of the source.
fn macro_bodies<'tree>(root: Node<'tree>, functions: &[Node<'tree>]) -> Vec<Node<'tree>> {
    let mut functions = functions.iter().peekable();
    let mut bodies = Vec::new();
    walk_preorder(root, |node| {
        let start = node.start_byte();
        while functions
            .next_if(|function| function.end_byte() <= start)
            .is_some()
        {}
        if functions
            .peek()
            .is_some_and(|function| function.id() == node.id())
        {
            return Walk::SkipChildren;
        }
        if node.kind() != "macro_invocation" {
            return Walk::Children;
        }
        let mut cursor = node.walk();
        bodies.extend(
            node.children(&mut cursor)
                .find(|child| child.kind() == "token_tree"),
        );
        Walk::SkipChildren
    });
    bodies
}

/// The function value that a JavaScript call has as its callee, as
/// `(function () { ... })()` and `(() => { ... }).call(this)` do.
fn called_function_value(call: Node<'_>) -> Option<Node<'_>> {
    let mut callee = call.child_by_field_name("function")?;
    loop {
        callee = match callee.kind() {
            "parenthesized_expression" => callee.named_child(0)?,
            "member_expression" => callee.child_by_field_name("object")?,
            "arrow_function" | "function_expression" => return Some(callee),
            _ => return None,
        };
    }
}

/// Keywords that should not be normalized.
fn is_keyword(token: &str) -> bool {
    matches!(
        token,
        // Go
        "func" | "return" | "if" | "else" | "for" | "range" | "switch" | "case" | "default"
        | "break" | "continue" | "goto" | "fallthrough" | "defer" | "go" | "select" | "chan"
        | "map" | "struct" | "interface" | "type" | "var" | "const" | "package" | "import"
        | "nil" | "true" | "false"
        // Rust
        | "fn" | "let" | "mut" | "match" | "loop" | "while" | "impl" | "trait" | "mod" | "use"
        | "pub" | "crate" | "self" | "Self" | "where" | "async" | "await" | "static" | "extern"
        | "unsafe" | "enum" | "move" | "ref" | "as" | "in"
        // Python
        | "def" | "class" | "elif" | "try" | "except" | "finally" | "with" | "lambda" | "yield"
        | "assert" | "raise" | "pass" | "del" | "global" | "nonlocal" | "and" | "or" | "not"
        | "is" | "from"
        // JavaScript/TypeScript
        | "function" | "new" | "this" | "super" | "extends" | "implements" | "export" | "throw"
        | "catch" | "instanceof" | "typeof" | "void" | "delete" | "debugger"
        // Common
        | "null" | "undefined"
    )
}

/// Check if a token is a literal value.
fn is_literal(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }

    let first = token.chars().next().expect("non-empty token checked above");

    // String literal
    if first == '"' || first == '\'' || first == '`' {
        return true;
    }

    // Number literal
    if first.is_ascii_digit() {
        return true;
    }

    // Negative number
    if first == '-' && token.len() > 1 {
        if let Some(second) = token.chars().nth(1) {
            if second.is_ascii_digit() {
                return true;
            }
        }
    }

    false
}

/// Normalize tokens with a fresh identifier map.
/// Each fragment gets its own identifier numbering, so structurally identical
/// code in different files will produce identical token sequences.
fn normalize_tokens_fresh(tokens: &[String], config: &Config) -> Vec<String> {
    let mut identifier_map: HashMap<String, String> = HashMap::new();
    let mut counter = 0u32;

    tokens
        .iter()
        .filter_map(|token| {
            if token.is_empty() {
                return None;
            }

            // Keywords are not normalized
            if is_keyword(token) {
                return Some(token.clone());
            }

            // Literals
            if is_literal(token) {
                if config.normalize_literals {
                    return Some("LITERAL".to_string());
                }
                return Some(token.clone());
            }

            // Operators and delimiters are not normalized
            if is_operator_or_delimiter(token) {
                return Some(token.clone());
            }

            // Identifiers - use per-fragment canonical name
            if config.normalize_identifiers {
                if let Some(canonical) = identifier_map.get(token) {
                    return Some(canonical.clone());
                }
                let canonical = format!("VAR_{counter}");
                counter += 1;
                identifier_map.insert(token.clone(), canonical.clone());
                return Some(canonical);
            }

            Some(token.clone())
        })
        .collect()
}

/// Check if a token is an operator or delimiter.
fn is_operator_or_delimiter(token: &str) -> bool {
    matches!(
        token,
        "+" | "-"
            | "*"
            | "/"
            | "%"
            | "="
            | "=="
            | "!="
            | "==="
            | "!=="
            | "??"
            | "<"
            | ">"
            | "<="
            | ">="
            | "&&"
            | "||"
            | "!"
            | "&"
            | "|"
            | "^"
            | "<<"
            | ">>"
            | "+="
            | "-="
            | "*="
            | "/="
            | "%="
            | "&="
            | "|="
            | "^="
            | "<<="
            | ">>="
            | "++"
            | "--"
            | "->"
            | "=>"
            | "::"
            | ".."
            | "..."
            | "?"
            | ":"
            | "("
            | ")"
            | "["
            | "]"
            | "{"
            | "}"
            | ","
            | ";"
            | "."
    )
}

/// The comment syntax that `tokenize` skips.
#[derive(Debug, Clone, Copy, Default)]
struct CommentSyntax {
    /// `//` to the end of the line, and `/* ... */`.
    slashes: bool,
    /// `#` to the end of the line.
    hash: bool,
    /// A `#` starts a comment only at the start of a word, as in Bash, where
    /// `$#` and `${#name}` are not comments.
    word_start: bool,
}

impl CommentSyntax {
    /// The syntax of a file without a language.
    const SLASHES: Self = Self {
        slashes: true,
        hash: false,
        word_start: false,
    };

    fn of(language: Language) -> Self {
        use Language::{Bash, Php, Python, Ruby};
        Self {
            // Python `//` is floor division.
            slashes: !matches!(language, Python | Ruby | Bash),
            hash: matches!(language, Python | Ruby | Bash | Php),
            word_start: language == Bash,
        }
    }

    /// Whether a comment starts at `start`. `previous` is the character
    /// before `start`, and `next` is the character after it.
    fn starts_at(self, c: char, previous: Option<char>, next: Option<char>) -> bool {
        match c {
            // The end of a JavaScript regular expression such as `/\//` has
            // the escaped `/` next to the closing `/`.
            '/' => self.slashes && previous != Some('\\') && matches!(next, Some('/' | '*')),
            // PHP `#[...]` is an attribute.
            '#' if self.word_start => {
                self.hash && previous.is_none_or(|c| c.is_whitespace() || ";&|()".contains(c))
            }
            '#' => self.hash && next != Some('['),
            _ => false,
        }
    }
}

/// Tokenize code into tokens.
fn tokenize(content: &str, comments: CommentSyntax) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = content.char_indices().peekable();

    while let Some((start, c)) = chars.next() {
        // Skip whitespace
        if c.is_whitespace() {
            continue;
        }

        let previous = content[..start].chars().next_back();
        let next = chars.peek().map(|(_, next)| *next);
        if comments.starts_at(c, previous, next) {
            if c == '/' && next == Some('*') {
                chars.next();
                let mut star = false;
                for (_, current) in chars.by_ref() {
                    if star && current == '/' {
                        break;
                    }
                    star = current == '*';
                }
            } else {
                while chars.next_if(|(_, current)| *current != '\n').is_some() {}
            }
            continue;
        }

        // String literals
        if c == '"' || c == '\'' || c == '`' {
            let mut escaped = false;
            for (_, current) in chars.by_ref() {
                if escaped {
                    escaped = false;
                } else if current == '\\' {
                    escaped = true;
                } else if current == c {
                    break;
                }
            }
            let end = chars.peek().map_or(content.len(), |(index, _)| *index);
            tokens.push(content[start..end].to_string());
            continue;
        }

        // Numbers. A minus sign is always an operator, so `x-1` and `x - 1`
        // give the same tokens.
        if c.is_ascii_digit() {
            while chars.peek().is_some_and(|(_, next)| {
                next.is_ascii_digit()
                    || matches!(
                        next,
                        '.' | '_'
                            | 'x'
                            | 'X'
                            | 'b'
                            | 'B'
                            | 'o'
                            | 'O'
                            | 'a'..='f'
                            | 'A'..='F'
                    )
            }) {
                chars.next();
            }
            let end = chars.peek().map_or(content.len(), |(index, _)| *index);
            tokens.push(content[start..end].to_string());
            continue;
        }

        // Identifiers and keywords
        if c.is_alphabetic() || c == '_' {
            while chars
                .peek()
                .is_some_and(|(_, next)| next.is_alphanumeric() || *next == '_')
            {
                chars.next();
            }
            let end = chars.peek().map_or(content.len(), |(index, _)| *index);
            tokens.push(content[start..end].to_string());
            continue;
        }

        // Guard operator matching by the first byte, then allocate only the
        // operator that is actually emitted.
        let rest = &content[start..];
        let operator_len = if matches!(c, '<' | '>' | '.' | '=' | '!')
            && ["<<=", ">>=", "...", "===", "!=="]
                .iter()
                .any(|operator| rest.starts_with(operator))
        {
            3
        } else if matches!(
            c,
            '=' | '!' | '<' | '>' | '&' | '|' | '+' | '-' | '*' | '/' | '%' | '^' | ':' | '.' | '?'
        ) && [
            "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "+=", "-=", "*=", "/=", "%=", "&=",
            "|=", "^=", "++", "--", "->", "=>", "::", "..", "??",
        ]
        .iter()
        .any(|operator| rest.starts_with(operator))
        {
            2
        } else {
            0
        };
        if operator_len > 0 {
            for _ in 1..operator_len {
                chars.next();
            }
            tokens.push(content[start..start + operator_len].to_string());
            continue;
        }

        // Single character
        tokens.push(c.to_string());
    }

    tokens
}

/// Generate the k-shingles of the tokens as a sorted multiset.
///
/// Each shingle hash includes the occurrence number of its token window, so
/// the n-th copy of a window is a different element. The Jaccard similarity
/// of two such sets is the multiset Jaccard similarity. With a plain set, a function with many copies of one block has the
/// same shingles as a function with few copies.
fn generate_k_shingles(tokens: &[String], k: usize) -> Vec<u64> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let window_size = k.clamp(1, tokens.len());
    let mut occurrences: HashMap<u64, u64> = HashMap::new();
    let mut shingles = Vec::with_capacity(tokens.len() + 1 - window_size);
    let mut bytes = Vec::new();

    for window in tokens.windows(window_size) {
        bytes.clear();
        for token in window {
            bytes.extend_from_slice(token.as_bytes());
            bytes.push(0);
        }
        let window_hash = first_u64(blake3::hash(&bytes));
        let occurrence = occurrences.entry(window_hash).or_insert(0);
        *occurrence += 1;
        let mut keyed = [0u8; 16];
        keyed[..8].copy_from_slice(&window_hash.to_le_bytes());
        keyed[8..].copy_from_slice(&occurrence.to_le_bytes());
        shingles.push(first_u64(blake3::hash(&keyed)));
    }

    shingles.sort_unstable();
    shingles.dedup();
    shingles
}

fn first_u64(hash: blake3::Hash) -> u64 {
    u64::from_le_bytes(
        hash.as_bytes()[..8]
            .try_into()
            .expect("blake3 hash is always 32 bytes"),
    )
}

/// The exact Jaccard similarity of two sorted shingle sets.
fn exact_jaccard(left: &[u64], right: &[u64]) -> f64 {
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    let (mut i, mut j, mut shared) = (0, 0, 0usize);
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                shared += 1;
                i += 1;
                j += 1;
            }
        }
    }
    shared as f64 / (left.len() + right.len() - shared) as f64
}

/// Whether two fragments are the same lines of one file, or share lines.
fn overlapping(left: &CodeFragment, right: &CodeFragment) -> bool {
    left.file == right.file
        && left.start_line <= right.end_line
        && right.start_line <= left.end_line
}

fn hash_tokens(tokens: &[String]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(tokens.join(" ").as_bytes())
}

/// Calculate percentile from sorted values.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clones_are_in_the_order_of_the_similarity_and_then_of_the_size() {
        let pair = |file: &str, similarity: f64, lines: usize| Clone {
            clone_type: CloneType::Type1,
            similarity,
            file_a: file.to_string(),
            file_b: "z.rs".to_string(),
            start_line_a: 1,
            end_line_a: lines as u32,
            start_line_b: 1,
            end_line_b: lines as u32,
            lines_a: lines,
            lines_b: lines,
            group_id: 1,
        };
        let mut clones = vec![
            pair("a.rs", 0.9, 10),
            pair("c.rs", 1.0, 10),
            pair("b.rs", 1.0, 10),
            pair("d.rs", 1.0, 40),
        ];
        rank_clones(&mut clones);
        let order: Vec<&str> = clones.iter().map(|clone| clone.file_a.as_str()).collect();
        assert_eq!(order, ["d.rs", "b.rs", "c.rs", "a.rs"]);
    }
    use crate::config::Config as CoreConfig;
    use crate::core::FileSet;
    use std::fs;
    use tempfile::TempDir;

    fn analyze_sources(sources: &[(&str, &str)]) -> Analysis {
        let tmp_dir = TempDir::new().unwrap();
        for (name, code) in sources {
            fs::write(tmp_dir.path().join(name), code).unwrap();
        }
        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));
        Analyzer::new()
            .with_min_tokens(20)
            .with_similarity_threshold(0.6)
            .analyze(&ctx)
            .unwrap()
    }

    const BASE_FUNCTION: &str = "package main\n\nfunc total(items []int) int {\n\tsum := 0\n\tfor _, item := range items {\n\t\tif item > 10 {\n\t\t\tsum += item * 2\n\t\t} else {\n\t\t\tsum += item\n\t\t}\n\t}\n\treturn sum\n}\n";

    /// The MinHash fields stay until 6.0, so code that sets them still
    /// compiles. The search ignores them.
    #[test]
    #[allow(deprecated)]
    fn test_minhash_fields_are_ignored() {
        let renamed = BASE_FUNCTION.replace("total", "count");
        let tmp_dir = TempDir::new().unwrap();
        fs::write(tmp_dir.path().join("a.go"), BASE_FUNCTION).unwrap();
        fs::write(tmp_dir.path().join("b.go"), renamed).unwrap();
        let core = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &core).unwrap();
        let ctx = AnalysisContext::new(&file_set, &core, Some(tmp_dir.path()));
        let base = Config {
            min_tokens: 20,
            similarity_threshold: 0.6,
            ..Config::default()
        };
        let legacy = Config {
            num_hash_functions: 7,
            num_bands: 1,
            rows_per_band: 1,
            ..base.clone()
        };
        let expected = Analyzer::new().with_config(base).analyze(&ctx).unwrap();
        let actual = Analyzer::new().with_config(legacy).analyze(&ctx).unwrap();
        assert_eq!(expected.clones.len(), 1);
        assert_eq!(
            serde_json::to_value(&expected.clones).unwrap(),
            serde_json::to_value(&actual.clones).unwrap()
        );
    }

    /// A type 1 clone can differ in comments. A comment at the end of a line
    /// or in a line is not a token. Text in a string and the Python `//`
    /// operator are tokens.
    #[test]
    fn test_clone_type_ignores_comments_in_a_line() {
        let go = BASE_FUNCTION;
        let js = "function total(items) {\n  let sum = 0;\n  const url = \"http://a\";\n  for (const item of items) {\n    if (item > 10) {\n      sum += item * 2;\n    } else {\n      sum += item;\n    }\n  }\n  return sum + url.length;\n}\n";
        let py = "def total(items):\n    result = 0\n    for item in items:\n        if item > 10:\n            result += item // 2\n        else:\n            result += item\n    return result\n";
        let cases: &[(&str, &str, String, CloneType)] = &[
            (
                "a.go",
                go,
                go.replace("sum := 0", "sum := 0 // start at zero"),
                CloneType::Type1,
            ),
            (
                "a.go",
                go,
                go.replace("item * 2", "item /* + */ * 2"),
                CloneType::Type1,
            ),
            (
                "a.js",
                js,
                js.replace("let sum = 0;", "let sum = 0; // start"),
                CloneType::Type1,
            ),
            (
                "a.js",
                js,
                js.replace("http://a", "http://b"),
                CloneType::Type2,
            ),
            (
                "a.py",
                py,
                py.replace("result = 0", "result = 0  # start"),
                CloneType::Type1,
            ),
            (
                "a.py",
                py,
                py.replace("item // 2", "item / 2"),
                CloneType::Type3,
            ),
        ];
        let mut failures = Vec::new();
        for (name, original, changed, expected) in cases {
            let other = name.replace("a.", "b.");
            let analysis = analyze_sources(&[(name, original), (&other, changed)]);
            let types: Vec<CloneType> = analysis.clones.iter().map(|c| c.clone_type).collect();
            if types != [*expected] {
                failures.push(format!(
                    "{name} {types:?}, expected {expected:?}: {changed}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn only_clone(analysis: &Analysis) -> &Clone {
        assert_eq!(analysis.clones.len(), 1, "{:?}", analysis.clones);
        &analysis.clones[0]
    }

    #[test]
    fn test_clone_type1_differs_only_in_whitespace_and_comments() {
        let copy = "package main\n\n// total adds the items.\nfunc total(items []int) int {\n    sum := 0\n\n    for _, item := range items {\n        if item > 10 {\n            sum += item * 2\n        } else {\n            sum += item\n        }\n    }\n    return sum\n}\n";
        let analysis = analyze_sources(&[("a.go", BASE_FUNCTION), ("b.go", copy)]);
        let clone = only_clone(&analysis);
        assert_eq!(clone.clone_type, CloneType::Type1);
        assert_eq!(clone.similarity, 1.0);
        assert_eq!(analysis.groups[0].clone_type, CloneType::Type1);
    }

    #[test]
    fn test_clone_type2_differs_in_identifiers_and_literals() {
        let renamed = "package main\n\nfunc weight(values []int) int {\n\tacc := 0\n\tfor _, value := range values {\n\t\tif value > 99 {\n\t\t\tacc += value * 3\n\t\t} else {\n\t\t\tacc += value\n\t\t}\n\t}\n\treturn acc\n}\n";
        let analysis = analyze_sources(&[("a.go", BASE_FUNCTION), ("b.go", renamed)]);
        let clone = only_clone(&analysis);
        assert_eq!(clone.clone_type, CloneType::Type2);
        assert_eq!(clone.similarity, 1.0);
        assert_eq!(analysis.groups[0].clone_type, CloneType::Type2);
    }

    #[test]
    fn test_clone_type2_in_typescript() {
        let original = "function total(items: number[]): number {\n  let sum = 0;\n  for (const item of items) {\n    if (item > 10) {\n      sum += item * 2;\n    } else {\n      sum += item;\n    }\n  }\n  return sum;\n}\n";
        let renamed = "function weight(values: number[]): number {\n  let acc = 0;\n  for (const value of values) {\n    if (value > 99) {\n      acc += value * 3;\n    } else {\n      acc += value;\n    }\n  }\n  return acc;\n}\n";
        let analysis = analyze_sources(&[("a.ts", original), ("b.ts", renamed)]);
        let clone = only_clone(&analysis);
        assert_eq!(clone.clone_type, CloneType::Type2);
        assert_eq!(clone.similarity, 1.0);
    }

    /// `===` and `!==` are operators, so a change between them is not a
    /// change of a name.
    #[test]
    fn test_strict_comparison_operators_are_operators() {
        let config = Config::default();
        let tokens = |code: &str| {
            normalize_tokens_fresh(
                &tokenize(code, CommentSyntax::of(Language::JavaScript)),
                &config,
            )
        };
        assert_ne!(
            tokens("if (a === b) { f(); }"),
            tokens("if (a !== b) { f(); }")
        );
        assert_ne!(tokens("x = a ?? b;"), tokens("x = a || b;"));
    }

    /// The tokens do not depend on the spaces around a minus sign.
    #[test]
    fn test_minus_tokens_do_not_depend_on_spaces() {
        let tokens = |code: &str| tokenize(code, CommentSyntax::of(Language::Go));
        assert_eq!(tokens("return x-1"), tokens("return x - 1"));
        assert_eq!(tokens("y := -1"), tokens("y := - 1"));
    }

    /// `omen all` writes a result without clones, and reads it back.
    #[test]
    fn test_empty_analysis_reads_back() {
        let analysis = analyze_sources(&[("a.go", "package main\n")]);
        assert!(analysis.groups.is_empty());
        let text = serde_json::to_string(&analysis).unwrap();
        let read: Analysis = serde_json::from_str(&text).unwrap();
        assert!(read.clones.is_empty());
    }

    fn analyze_with(config: Config, sources: &[(&str, &str)]) -> Analysis {
        let tmp_dir = TempDir::new().unwrap();
        for (name, code) in sources {
            fs::write(tmp_dir.path().join(name), code).unwrap();
        }
        let core = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &core).unwrap();
        let ctx = AnalysisContext::new(&file_set, &core, Some(tmp_dir.path()));
        Analyzer::new().with_config(config).analyze(&ctx).unwrap()
    }

    const OTHER_FUNCTION: &str = "package main\n\nfunc other(text string) bool {\n\tswitch text {\n\tcase \"a\", \"b\":\n\t\treturn true\n\tdefault:\n\t\tfor index := 0; index < 3; index++ {\n\t\t\tprintln(index)\n\t\t}\n\t}\n\treturn false\n}\n";

    /// A group of one fragment has no pair, and its similarity is 1.
    #[test]
    fn test_group_of_one_has_a_finite_similarity() {
        let config = Config {
            min_tokens: 20,
            similarity_threshold: 0.6,
            min_group_size: 1,
            ..Config::default()
        };
        let analysis = analyze_with(
            config,
            &[
                ("a.go", BASE_FUNCTION),
                ("b.go", BASE_FUNCTION),
                ("c.go", OTHER_FUNCTION),
            ],
        );
        assert!(analysis.groups.len() >= 2, "{:?}", analysis.groups);
        for group in &analysis.groups {
            assert!(group.average_similarity.is_finite(), "{group:?}");
        }
    }

    /// No similarity is more than 1, so a threshold above 1 finds nothing.
    #[test]
    fn test_threshold_above_one_finds_no_clone() {
        let config = Config {
            min_tokens: 20,
            similarity_threshold: 1.1,
            ..Config::default()
        };
        let analysis = analyze_with(config, &[("a.go", BASE_FUNCTION), ("b.go", BASE_FUNCTION)]);
        assert!(analysis.clones.is_empty());
        assert_eq!(analysis.summary.duplicated_lines, 0);
    }

    /// At the threshold 0, each pair is a clone, also a pair with no shingle
    /// in common.
    #[test]
    fn test_threshold_zero_finds_each_pair() {
        let config = Config {
            min_tokens: 20,
            similarity_threshold: 0.0,
            ..Config::default()
        };
        let analyzer = Analyzer::new().with_config(config.clone());
        let left = analyzer.extract_fragments("a.go", BASE_FUNCTION.as_bytes());
        let right = analyzer.extract_fragments("c.go", OTHER_FUNCTION.as_bytes());
        assert_eq!(exact_jaccard(&left[0].shingles, &right[0].shingles), 0.0);
        let analysis = analyze_with(config, &[("a.go", BASE_FUNCTION), ("c.go", OTHER_FUNCTION)]);
        assert_eq!(analysis.clones.len(), 1, "{:?}", analysis.clones);
    }

    /// A file that the list gives two times does not make a pair with
    /// itself.
    #[test]
    fn test_clone_pairs_are_the_verified_pairs() {
        let tmp_dir = TempDir::new().unwrap();
        fs::write(tmp_dir.path().join("a.go"), BASE_FUNCTION).unwrap();
        fs::write(tmp_dir.path().join("b.go"), BASE_FUNCTION).unwrap();
        let root = tmp_dir.path().to_path_buf();
        let files = vec![root.join("a.go"), root.join("a.go"), root.join("b.go")];
        let file_set = FileSet::from_files(root.clone(), files);
        let core = CoreConfig::default();
        let ctx = AnalysisContext::new(&file_set, &core, Some(tmp_dir.path()));
        let analysis = Analyzer::new()
            .with_min_tokens(20)
            .with_similarity_threshold(0.6)
            .analyze(&ctx)
            .unwrap();
        for clone in &analysis.clones {
            assert!(
                clone.file_a != clone.file_b || clone.start_line_a != clone.start_line_b,
                "{clone:?}"
            );
        }
    }

    #[test]
    fn test_clone_type3_has_a_changed_statement() {
        let changed = "package main\n\nfunc total(items []int) int {\n\tsum := 0\n\tfor _, item := range items {\n\t\tif item > 10 {\n\t\t\tsum += item * 2\n\t\t} else {\n\t\t\tsum -= item\n\t\t}\n\t}\n\treturn sum\n}\n";
        let analysis = analyze_sources(&[("a.go", BASE_FUNCTION), ("b.go", changed)]);
        let clone = only_clone(&analysis);
        assert_eq!(clone.clone_type, CloneType::Type3);
        assert!(clone.similarity < 1.0, "{}", clone.similarity);
        assert_eq!(analysis.groups[0].clone_type, CloneType::Type3);
    }

    /// A group can join pairs of different types. Each pair gets its own
    /// type and similarity, not the values of the group.
    #[test]
    fn test_clone_pair_type_comes_from_the_pair() {
        let renamed = "package main\n\nfunc weight(values []int) int {\n\tacc := 0\n\tfor _, value := range values {\n\t\tif value > 99 {\n\t\t\tacc += value * 3\n\t\t} else {\n\t\t\tacc += value\n\t\t}\n\t}\n\treturn acc\n}\n";
        let analysis = analyze_sources(&[
            ("a.go", BASE_FUNCTION),
            ("b.go", BASE_FUNCTION),
            ("c.go", renamed),
        ]);
        assert_eq!(analysis.groups.len(), 1);
        assert_eq!(analysis.groups[0].clone_type, CloneType::Type2);
        let types: Vec<_> = analysis
            .clones
            .iter()
            .map(|clone| {
                (
                    clone.file_a.as_str(),
                    clone.file_b.as_str(),
                    clone.clone_type,
                )
            })
            .collect();
        assert_eq!(
            types,
            [
                ("a.go", "b.go", CloneType::Type1),
                ("a.go", "c.go", CloneType::Type2),
                ("b.go", "c.go", CloneType::Type2),
            ]
        );
    }

    /// The exact Jaccard similarity of this pair is 0.79. MinHash LSH with 20 bands
    /// of 10 rows did not give it as a candidate, so a pair above the
    /// threshold 0.7 was not reported.
    #[test]
    fn test_clone_finds_each_pair_at_the_threshold() {
        let original = "pub fn sum_first(values: &[u32]) -> u32 {\n    let mut total = 0;\n    let mut count = 0;\n    for value in values {\n        if *value > 10 {\n            total += value * 2;\n            count += 1;\n        } else if *value > 5 {\n            total += value + 3;\n            count += 2;\n        } else {\n            total += 1;\n        }\n    }\n    if count > 4 {\n        total / count\n    } else {\n        total\n    }\n}\n";
        let near = original.replace("sum_first", "sum_near").replace(
            "        total\n    }\n}",
            "        let scaled = total.saturating_add(count);\n        scaled.saturating_sub(1)\n    }\n}",
        );
        let tmp_dir = TempDir::new().unwrap();
        fs::write(tmp_dir.path().join("a.rs"), original).unwrap();
        fs::write(tmp_dir.path().join("b.rs"), near).unwrap();
        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));
        let analysis = Analyzer::new()
            .with_min_tokens(10)
            .with_similarity_threshold(0.7)
            .analyze(&ctx)
            .unwrap();
        assert_eq!(analysis.clones.len(), 1, "{:?}", analysis.clones);
        let similarity = analysis.clones[0].similarity;
        assert!((0.79..0.8).contains(&similarity), "{similarity}");
    }

    /// The similarity counts each repeated shingle. A function with three
    /// times the blocks of another function is not its clone.
    #[test]
    fn test_clone_repeated_blocks_are_counted() {
        let block = "\t\t&cli.StringFlag{\n\t\t\tName:    \"type\",\n\t\t\tAliases: []string{\"t\"},\n\t\t\tUsage:   \"the type\",\n\t\t},\n";
        let function = |name: &str, blocks: usize| {
            format!(
                "package main\n\nfunc {name}() []cli.Flag {{\n\treturn []cli.Flag{{\n{}\t}}\n}}\n",
                block.repeat(blocks)
            )
        };
        let analysis = analyze_sources(&[
            ("a.go", &function("short", 3)),
            ("b.go", &function("long", 9)),
        ]);
        assert!(analysis.clones.is_empty(), "{:?}", analysis.clones);
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "duplicates");
        assert_eq!(analyzer.config.min_tokens, 50);
    }

    /// Each analyzer that finds clones has the defaults of `[duplicates]`, so
    /// `all`, `report`, `score`, and `defect` agree with `clones`.
    #[test]
    fn test_default_is_the_configuration_default() {
        let configured = crate::config::DuplicatesConfig::default();
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.config.min_tokens, configured.min_tokens);
        assert_eq!(
            analyzer.config.similarity_threshold,
            configured.min_similarity
        );

        let mut config = CoreConfig::default();
        config.duplicates.min_tokens = 77;
        config.duplicates.min_similarity = 0.95;
        config.exclude_tests = false;
        let analyzer = Analyzer::from_config(&config);
        assert_eq!(analyzer.config.min_tokens, 77);
        assert_eq!(analyzer.config.similarity_threshold, 0.95);
        assert!(!analyzer.config.exclude_tests);
    }

    #[test]
    fn test_with_config() {
        let analyzer = Analyzer::new()
            .with_min_tokens(100)
            .with_similarity_threshold(0.8);
        assert_eq!(analyzer.config.min_tokens, 100);
        assert!((analyzer.config.similarity_threshold - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_tokenize() {
        let tokens = tokenize("func main() { x := 42 }", CommentSyntax::of(Language::Go));
        assert!(tokens.contains(&"func".to_string()));
        assert!(tokens.contains(&"main".to_string()));
        assert!(tokens.contains(&"42".to_string()));
        assert!(tokens.contains(&"{".to_string()));
        assert!(tokens.contains(&"}".to_string()));
    }

    #[test]
    fn test_tokenize_with_strings() {
        let tokens = tokenize(r#"x := "hello world""#, CommentSyntax::of(Language::Go));
        assert!(tokens.contains(&"x".to_string()));
        assert!(tokens.contains(&r#""hello world""#.to_string()));
    }

    #[test]
    fn test_is_keyword() {
        assert!(is_keyword("func"));
        assert!(is_keyword("fn"));
        assert!(is_keyword("def"));
        assert!(is_keyword("function"));
        assert!(!is_keyword("myFunction"));
        assert!(!is_keyword("variable"));
    }

    #[test]
    fn test_is_literal() {
        assert!(is_literal("42"));
        assert!(is_literal("-123"));
        assert!(is_literal(r#""hello""#));
        assert!(is_literal("'a'"));
        assert!(!is_literal("func"));
        assert!(!is_literal("myVar"));
    }

    #[test]
    fn test_is_operator() {
        assert!(is_operator_or_delimiter("+"));
        assert!(is_operator_or_delimiter("=="));
        assert!(is_operator_or_delimiter("("));
        assert!(is_operator_or_delimiter("}"));
        assert!(!is_operator_or_delimiter("func"));
    }

    #[test]
    fn test_generate_k_shingles() {
        let tokens: Vec<String> = vec!["a", "b", "c", "d", "e"]
            .into_iter()
            .map(String::from)
            .collect();
        let shingles = generate_k_shingles(&tokens, 3);
        assert_eq!(shingles.len(), 3); // "abc", "bcd", "cde"
    }

    #[test]
    fn test_generate_k_shingles_short() {
        let tokens: Vec<String> = vec!["a", "b"].into_iter().map(String::from).collect();
        let shingles = generate_k_shingles(&tokens, 5);
        assert_eq!(shingles.len(), 1); // Falls back to whole sequence
    }

    #[test]
    fn test_exact_jaccard_of_equal_tokens() {
        let analyzer = Analyzer::new();

        // Identical tokens should have perfect similarity
        let tokens1: Vec<String> = (0..60).map(|i| format!("token{}", i)).collect();
        let shingles = generate_k_shingles(&tokens1, analyzer.config.shingle_size);
        let similarity = exact_jaccard(&shingles, &shingles);
        assert!((similarity - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_exact_jaccard_of_different_tokens() {
        let analyzer = Analyzer::new();

        // Completely different tokens should have similarity 0
        let tokens1: Vec<String> = (0..60).map(|i| format!("alpha{}", i)).collect();
        let tokens2: Vec<String> = (0..60).map(|i| format!("beta{}", i)).collect();
        let similarity = exact_jaccard(
            &generate_k_shingles(&tokens1, analyzer.config.shingle_size),
            &generate_k_shingles(&tokens2, analyzer.config.shingle_size),
        );
        assert!(similarity < 0.1); // Should be very low
    }

    #[test]
    fn test_percentile() {
        let values: Vec<f64> = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        assert!((percentile(&values, 50.0) - 3.0).abs() < 0.001);
        assert!((percentile(&values, 0.0) - 1.0).abs() < 0.001);
        assert!((percentile(&values, 100.0) - 5.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_empty() {
        let values: Vec<f64> = vec![];
        assert!((percentile(&values, 50.0) - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_tokens_have_no_comment() {
        let code = "  func main() {\n    // comment\n    x := 1\n  }";
        let tokens = tokenize(code, CommentSyntax::of(Language::Go));
        assert_eq!(
            tokens,
            ["func", "main", "(", ")", "{", "x", ":", "=", "1", "}"]
        );
    }

    #[test]
    fn test_canonicalize_identifier_consistency() {
        let config = Config::default();

        // Same identifier within a fragment should get the same canonical name
        let tokens = vec![
            "myVariable".to_string(),
            "otherVariable".to_string(),
            "myVariable".to_string(),
            "myVariable".to_string(),
        ];
        let normalized = normalize_tokens_fresh(&tokens, &config);

        // myVariable appears first -> VAR_0
        // otherVariable appears second -> VAR_1
        assert_eq!(normalized[0], "VAR_0");
        assert_eq!(normalized[1], "VAR_1");
        assert_eq!(normalized[2], "VAR_0"); // Same as first
        assert_eq!(normalized[3], "VAR_0"); // Same as first
    }

    /// Test Ruby fragment extraction works correctly.
    #[test]
    fn test_ruby_fragment_extraction() {
        let analyzer = Analyzer::new().with_min_tokens(5);

        let code = r#"class UserService
  def find_user(email)
    return @cache[email] if @cache[email]
    user = @repo.find(email)
    if user
      @cache[email] = user
      return user
    end
    nil
  end
end
"#;
        let fragments = analyzer.extract_fragments("test.rb", code.as_bytes());

        // We should extract the find_user method as a fragment
        assert!(
            !fragments.is_empty(),
            "Should extract at least one fragment from Ruby file"
        );

        // The fragment should contain the full method (lines 2-11)
        let frag = &fragments[0];
        assert!(
            frag.tokens.len() >= 10,
            "Ruby method should have at least 10 tokens, got {}",
            frag.tokens.len()
        );
    }

    /// Test Ruby token normalization produces identical tokens for structurally identical code.
    #[test]
    fn test_ruby_token_similarity() {
        let analyzer = Analyzer::new().with_min_tokens(5);

        let code1 = r#"def find_user(email)
  return @cache[email] if @cache[email]
  user = @repo.find(email)
  if user
    @cache[email] = user
    return user
  end
  nil
end
"#;
        let code2 = r#"def find_product(sku)
  return @cache[sku] if @cache[sku]
  product = @repo.find(sku)
  if product
    @cache[sku] = product
    return product
  end
  nil
end
"#;
        let frags1 = analyzer.extract_fragments("a.rb", code1.as_bytes());
        let frags2 = analyzer.extract_fragments("b.rb", code2.as_bytes());

        assert!(!frags1.is_empty(), "Should extract fragment from code1");
        assert!(!frags2.is_empty(), "Should extract fragment from code2");

        // Per-fragment normalization means structurally identical code produces
        // identical token sequences
        assert_eq!(
            frags1[0].tokens, frags2[0].tokens,
            "Structurally identical Ruby methods should produce identical normalized tokens"
        );

        let similarity = exact_jaccard(&frags1[0].shingles, &frags2[0].shingles);

        // Identical tokens should produce perfect similarity
        assert!(
            (similarity - 1.0).abs() < 0.001,
            "Expected similarity = 1.0, got {:.2}",
            similarity
        );
    }

    /// Ruby functions should be detected as clones when they have similar structure
    #[test]
    fn test_analyze_ruby_clones() {
        let tmp_dir = TempDir::new().unwrap();

        // Two Ruby files with structurally similar methods
        let code1 = r#"class UserService
  def find_user_by_email(email)
    return @cache[email] if @cache[email]
    user = @repository.find_by(email: email)
    if user
      @cache[email] = user
      @logger.info("Found user")
      @metrics.increment(:user_found)
      return user
    end
    @logger.warn("User not found")
    @metrics.increment(:user_not_found)
    nil
  end
end
"#;
        let code2 = r#"class ProductService
  def find_product_by_sku(sku)
    return @cache[sku] if @cache[sku]
    product = @repository.find_by(sku: sku)
    if product
      @cache[sku] = product
      @logger.info("Found product")
      @metrics.increment(:product_found)
      return product
    end
    @logger.warn("Product not found")
    @metrics.increment(:product_not_found)
    nil
  end
end
"#;

        let file1 = tmp_dir.path().join("user_service.rb");
        let file2 = tmp_dir.path().join("product_service.rb");
        fs::write(&file1, code1).unwrap();
        fs::write(&file2, code2).unwrap();

        let analyzer = Analyzer::new()
            .with_min_tokens(15)
            .with_similarity_threshold(0.7);

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analysis = analyzer.analyze(&ctx).unwrap();

        assert_eq!(analysis.total_files_scanned, 2, "expected 2 files scanned");
        // Should detect the similar Ruby methods as clones
        assert!(
            !analysis.groups.is_empty(),
            "Expected at least 1 clone group for similar Ruby methods, got 0. \
             Summary: total_lines={}, duplicated_lines={}",
            analysis.summary.total_lines,
            analysis.summary.duplicated_lines
        );
    }

    #[test]
    fn test_outermost_functions_of_each_form() {
        type Case<'a> = (&'a str, &'a str, &'a [(usize, usize)]);
        let cases: &[Case<'_>] = &[
            (
                "a.go",
                "package p\nfunc main() {\n}\nfunc (s *Server) Start() {\n}\nvar x = 1\n",
                &[(2, 3), (4, 5)],
            ),
            (
                "a.rs",
                "fn main() {\n}\nimpl S {\n    pub fn analyze(&self) {\n    }\n}\nconst X: u8 = 1;\n",
                &[(1, 2), (4, 5)],
            ),
            (
                "a.py",
                "def my_func():\n    pass\nclass MyClass:\n    def __init__(self):\n        pass\n",
                &[(1, 2), (4, 5)],
            ),
            (
                "a.rb",
                "def my_method\n  1\nend\nclass MyClass\n  def self.class_method\n    2\n  end\nend\n",
                &[(1, 3), (5, 7)],
            ),
            (
                "a.js",
                "function hello() {\n}\nconst x = () => {\n  const y = () => {\n  };\n};\nconst z = 1;\n",
                &[(1, 2), (3, 6)],
            ),
            (
                "scope.js",
                "(function () {\n  function a() {\n  }\n  function b() {\n  }\n})();\n(() => {\n  run();\n}).call(this);\n",
                &[(2, 3), (4, 5), (7, 9)],
            ),
            (
                "A.java",
                "interface A {\n  void none(int a);\n}\nrecord R(int a) {\n  R {\n  }\n  R(long b) {\n  }\n}\n",
                &[(5, 6), (7, 8)],
            ),
            (
                "A.cs",
                "void Top() {\n}\nclass A {\n  A() {\n  }\n  ~A() {\n  }\n  public static A operator +(A a, A b) {\n    return a;\n  }\n}\n",
                &[(1, 2), (4, 5), (6, 7), (8, 10)],
            ),
        ];
        for (name, code, expected) in cases {
            let language = Language::detect(Path::new(name)).unwrap();
            let parsed = TreeSitterParser::new()
                .parse(code.as_bytes(), language, Path::new(name))
                .unwrap();
            let lines: Vec<(usize, usize)> = outermost_functions(parsed.root_node(), language)
                .iter()
                .map(|node| (node.start_position().row + 1, node.end_position().row + 1))
                .collect();
            assert_eq!(&lines, expected, "{name}");
        }
    }

    /// One function that two files have, for each language. The signature has
    /// more than one line where the language permits it, the function is in a
    /// type where the language has types, and a short function is before it.
    #[test]
    fn test_a_copied_function_is_a_clone_in_each_language() {
        const BODY: &str = "    int sum = 0;\n    for (int i = 0; i < limit; i++) {\n      if (i > factor) {\n        sum += i * factor;\n      } else {\n        sum -= i;\n      }\n    }\n    return sum;\n  }\n";
        const JS_BODY: &str = "    let sum = 0;\n    for (let i = 0; i < limit; i++) {\n      if (i > factor) {\n        sum += i * factor;\n      } else {\n        sum -= i;\n      }\n    }\n    return sum;\n  }\n";
        const PHP_BODY: &str = "    $sum = 0;\n    for ($i = 0; $i < $limit; $i++) {\n      if ($i > $factor) {\n        $sum += $i * $factor;\n      } else {\n        $sum -= $i;\n      }\n    }\n    return $sum;\n  }\n";
        let go = "func scale(\n\tlimit int,\n\tfactor int,\n) int {\n\tsum := 0\n\tfor i := 0; i < limit; i++ {\n\t\tif i > factor {\n\t\t\tsum += i * factor\n\t\t} else {\n\t\t\tsum -= i\n\t\t}\n\t}\n\treturn sum\n}\n";
        let rust = "    fn scale(\n        limit: i32,\n        factor: i32,\n    ) -> i32 {\n        let mut sum = 0;\n        for i in 0..limit {\n            if i > factor {\n                sum += i * factor;\n            } else {\n                sum -= i;\n            }\n        }\n        sum\n    }\n";
        let python = "    def scale(\n        self,\n        limit,\n        factor,\n    ):\n        total = 0\n        for i in range(limit):\n            if i > factor:\n                total += i * factor\n            else:\n                total -= i\n        return total\n";
        let ruby = "  def scale(\n    limit,\n    factor\n  )\n    sum = 0\n    limit.times do |i|\n      if i > factor\n        sum += i * factor\n      else\n        sum -= i\n      end\n    end\n    sum\n  end\n";
        let bash = "scale() {\n  local sum=0 count=$#\n  for i in \"$@\"; do\n    if [ \"$i\" -gt \"$count\" ]; then\n      sum=$((sum + i * count))\n    else\n      sum=$((sum - i))\n    fi\n  done\n  echo \"$sum\"\n}\n";
        let c = format!("int scale(\n    int limit,\n    int factor) {{\n{BODY}");
        let method = format!("  public int scale(\n      int limit,\n      int factor) {{\n{BODY}");
        let js = format!("  scale(\n    limit,\n    factor,\n  ) {{\n{JS_BODY}");
        let ts =
            format!("  scale(\n    limit: number,\n    factor: number,\n  ): number {{\n{JS_BODY}");
        let php = format!(
            "  public function scale(\n    int $limit,\n    int $factor\n  ): int {{\n{PHP_BODY}"
        );
        // The extensions, the function, the text of the file before the
        // function, and the text after it. `N` is different in the two files.
        type Case<'a> = (&'a [&'a str], &'a str, &'a str, &'a str);
        let cases: &[Case<'_>] = &[
            (
                &["go"],
                go,
                "package main\n\nfunc oneN() int { return 1 }\n\n",
                "",
            ),
            (
                &["rs"],
                rust,
                "struct TypeN;\nimpl TypeN {\n    fn oneN() -> i32 { 1 }\n\n",
                "}\n",
            ),
            (
                &["py", "pyi"],
                python,
                "class TypeN:\n    def one(self): return 1\n\n",
                "",
            ),
            (
                &["rb", "rake"],
                ruby,
                "class TypeN\n  def one = 1\n\n",
                "end\n",
            ),
            (
                &["sh", "bash"],
                bash,
                "oneN() { echo 1; }\n\n",
                "\nscale N\n",
            ),
            (
                &["c", "h"],
                &c,
                "static int oneN(void) { return 1; }\n\n",
                "",
            ),
            (
                &["cpp", "cc", "cxx", "hpp", "hh", "hxx"],
                &method.replace("public ", ""),
                "class TypeN {\n  int one() { return 1; }\n\n",
                "};\n",
            ),
            (
                &["java"],
                &method,
                "class TypeN {\n  char one() { return 'a'; }\n\n",
                "}\n",
            ),
            (
                &["cs"],
                &method,
                "class TypeN {\n  int One() { return 1; }\n\n",
                "}\n",
            ),
            (
                &["js", "mjs", "cjs", "jsx"],
                &js,
                "class TypeN {\n  one() { return 1; }\n\n",
                "}\n",
            ),
            (
                &["ts", "mts", "cts", "tsx"],
                &ts,
                "class TypeN {\n  one(): number { return 1; }\n\n",
                "}\n",
            ),
            (
                &["php"],
                &php,
                "<?php\nclass TypeN {\n  function one() { return 1; }\n\n",
                "}\n",
            ),
        ];
        let mut failures = Vec::new();
        for (extensions, function, before, after) in cases {
            for extension in *extensions {
                let file = |number: &str| {
                    let (before, after) = (before.replace('N', number), after.replace('N', number));
                    format!("{before}{function}{after}")
                };
                let analysis = analyze_with(
                    Config {
                        min_tokens: 30,
                        similarity_threshold: 0.9,
                        ..Config::default()
                    },
                    &[
                        (&format!("a.{extension}"), &file("1")),
                        (&format!("b.{extension}"), &file("22")),
                    ],
                );
                let first = before.lines().count() as u32 + 1;
                let last = first + function.lines().count() as u32 - 1;
                let found: Vec<_> = analysis
                    .clones
                    .iter()
                    .map(|c| (c.clone_type, c.start_line_a, c.end_line_a, c.end_line_b))
                    .collect();
                if found != [(CloneType::Type1, first, last, last)] {
                    failures.push(format!("{extension}: {found:?}, expected {first}-{last}"));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// A statement that starts with `*` is code, and the lines of a block
    /// comment are not.
    #[test]
    fn test_a_pointer_store_is_not_a_comment() {
        let original = "int store(int *p, int n) {\n  int sum = 0;\n  while (n > 0) {\n    sum += n;\n    n--;\n  }\n  *p = sum;\n  return n + 1;\n}\n";
        let removed = original.replace("  *p = sum;\n", "");
        let analysis = analyze_sources(&[("a.c", original), ("b.c", &removed)]);
        assert_eq!(only_clone(&analysis).clone_type, CloneType::Type3);
        let commented = original.replace("  *p", "  /* first\n     second\n   * third */\n  *p");
        let analysis = analyze_sources(&[("a.c", original), ("b.c", &commented)]);
        assert_eq!(only_clone(&analysis).clone_type, CloneType::Type1);
    }

    /// Two copies of a file whose functions are all small are a clone of the
    /// whole file. A file with a large function has no such fragment.
    #[test]
    fn test_a_file_of_small_functions_is_one_fragment() {
        let small = "int one(void) { return 1; }\nint two(void) { return 2; }\nint three(void) { return 3; }\n";
        let analyzer = Analyzer::new().with_min_tokens(20);
        let lines = |code: &str| {
            let fragments = analyzer.extract_fragments("a.c", code.as_bytes());
            fragments
                .iter()
                .map(|fragment| (fragment.start_line, fragment.end_line))
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(small), [(1, 3)]);
        let large = "int four(int a, int b) {\n  return a * b + a * a + b * b;\n}\n";
        assert_eq!(lines(&format!("{small}{large}")), [(4, 6)]);
    }

    /// The grammar gives only tokens for the body of a macro call.
    #[test]
    fn test_functions_in_a_rust_macro_call_are_fragments() {
        let run = |name: &str| {
            let statements: String = (0..8)
                .map(|n| format!("        let v{n} = input * {n} + 1;\n"))
                .collect();
            format!(
                "    pub fn {name}(&self, input: u32) -> u32 {{\n{statements}        v0\n    }}\n"
            )
        };
        let (one, two) = (run("one"), run("two"));
        let lines = |code: &str| {
            Analyzer::new()
                .with_min_tokens(20)
                .extract_fragments("a.rs", code.as_bytes())
                .iter()
                .map(|fragment| (fragment.start_line, fragment.end_line))
                .collect::<Vec<_>>()
        };
        for (code, expected) in [
            // One macro call, and one in an `impl` block after a function.
            (
                format!("cfg_net! {{\nimpl A {{\n{one}}}\n}}\nimpl B {{\n{two}cfg_rt! {{\n{one}}}\n}}\n"),
                vec![(3, 13), (17, 27), (29, 39)],
            ),
            // A macro call in a macro call, with text before the first line.
            (
                format!("cfg_a! {{ cfg_b! {{ struct \u{e9}; impl A {{\n{one}}} }}\n{two}}}\n"),
                vec![(2, 12), (14, 24)],
            ),
            // The body of `cfg_if!` is not Rust, and each block in it is.
            (
                format!("cfg_if::cfg_if! {{\n  if #[cfg(unix)] {{\n{one}  }} else {{\n{two}  }}\n}}\n"),
                vec![(3, 13), (15, 25)],
            ),
            // A macro in a function is a part of the function.
            (
                format!("fn main() {{\n  cfg_net! {{\n{one}  }}\n}}\n"),
                vec![(1, 15)],
            ),
            // The test code in a macro call and around it is excluded.
            (
                format!("cfg_test! {{\n#[cfg(test)]\nmod tests {{\n{one}}}\n}}\n#[cfg(test)]\nmod more {{\ncfg_net! {{\n{two}}}\n}}\n"),
                vec![],
            ),
        ] {
            assert_eq!(lines(&code), expected, "{code}");
        }
        // Text that is not Rust, and calls nested deeper than the limit.
        let deep = format!("{}{one}{}", "a! { ".repeat(2_000), "}".repeat(2_000));
        for code in ["html! { <p>{ \"a\" }</p> }\n", "a! { b }\n", &deep] {
            let last = code.lines().count() as u32;
            assert!(
                lines(code).iter().all(|place| *place == (1, last)),
                "{code}"
            );
        }
    }

    #[test]
    fn test_a_function_in_a_rust_macro_call_is_a_clone() {
        let run = "cfg_net! {\nimpl A {\n    pub fn run(&self, input: u32) -> u32 {\n        let first = input * 2 + 1;\n        let second = first * input - 3;\n        let third = second + first * input;\n        first + second + third\n    }\n}\n}\n";
        let other = |size: usize| {
            let calls: String = (0..size)
                .map(|n| format!("    call_{n}(\"{n}\");\n"))
                .collect();
            format!("fn other() {{\n{calls}}}\n{run}")
        };
        let analysis = analyze_sources(&[("a.rs", &other(20)), ("b.rs", &format!("{run}fn b(x: [u8; 4]) -> bool {{\n    match x {{ [a, .., b] if a > b || b == 0 => true, [_, c, ..] => c < 9, _ => loop {{ break false }} }}\n}}\n"))]);
        let clones: Vec<_> = analysis
            .clones
            .iter()
            .map(|clone| {
                (
                    (clone.start_line_a, clone.end_line_a),
                    (clone.start_line_b, clone.end_line_b),
                    clone.similarity,
                )
            })
            .collect();
        assert_eq!(clones, [((25, 30), (3, 8), 1.0)]);
    }

    /// Test from Go: exact clones should be detected
    #[test]
    fn test_analyze_exact_clones() {
        let tmp_dir = TempDir::new().unwrap();

        // Create two files with identical functions
        let code = r#"package main

func duplicate() int {
    x := 1
    y := 2
    z := 3
    result := x + y + z
    if result > 5 {
        return result
    }
    return 0
}
"#;
        let file1 = tmp_dir.path().join("a.go");
        let file2 = tmp_dir.path().join("b.go");
        fs::write(&file1, code).unwrap();
        fs::write(&file2, code).unwrap();

        let analyzer = Analyzer::new()
            .with_min_tokens(10)
            .with_similarity_threshold(0.8);

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analysis = analyzer.analyze(&ctx).unwrap();

        assert_eq!(analysis.total_files_scanned, 2);
        // Should find at least one clone group
        assert!(
            !analysis.groups.is_empty(),
            "Expected at least 1 clone group, got {}",
            analysis.groups.len()
        );
    }

    /// Test from Go: no clones should be found for different code
    #[test]
    fn test_analyze_no_clones() {
        let tmp_dir = TempDir::new().unwrap();

        let file1 = tmp_dir.path().join("a.go");
        let code1 = r#"package main

func funcA() int {
    return 1
}
"#;
        fs::write(&file1, code1).unwrap();

        let file2 = tmp_dir.path().join("b.go");
        let code2 = r#"package main

func funcB() string {
    return "hello"
}
"#;
        fs::write(&file2, code2).unwrap();

        let analyzer = Analyzer::new().with_min_tokens(50); // High threshold to avoid small matches

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analysis = analyzer.analyze(&ctx).unwrap();

        assert_eq!(analysis.clones.len(), 0, "expected no clones");
    }

    /// Test from Go: empty files should not produce clones
    #[test]
    fn test_analyze_empty_files() {
        let tmp_dir = TempDir::new().unwrap();

        let file1 = tmp_dir.path().join("a.go");
        fs::write(&file1, "package main\n").unwrap();

        let analyzer = Analyzer::new();

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analysis = analyzer.analyze(&ctx).unwrap();

        assert_eq!(
            analysis.clones.len(),
            0,
            "expected no clones from minimal file"
        );
    }

    #[test]
    fn test_summary_add_clone_stats() {
        let mut summary = AnalysisSummary::default();

        let clone = Clone {
            clone_type: CloneType::Type1,
            similarity: 0.95,
            file_a: "a.go".to_string(),
            file_b: "b.go".to_string(),
            start_line_a: 1,
            end_line_a: 10,
            start_line_b: 1,
            end_line_b: 10,
            lines_a: 10,
            lines_b: 10,
            group_id: 1,
        };

        summary.add_clone_stats(&clone);

        assert_eq!(summary.total_clones, 1);
        assert_eq!(summary.type1_count, 1);
        // duplicated_lines is now calculated separately from unique group instances
        assert_eq!(summary.duplicated_lines, 0);
    }

    #[test]
    fn test_config_defaults() {
        let cfg = Config::default();

        assert!(cfg.min_tokens > 0, "MinTokens should be positive");
        assert!(
            cfg.similarity_threshold > 0.0 && cfg.similarity_threshold <= 1.0,
            "SimilarityThreshold should be in (0, 1]"
        );
        assert!(cfg.exclude_tests, "exclude_tests should default to true");
    }

    /// The tokenizer reads the text as a comment and gives no token of it.
    fn is_comment(text: &str, language: Language) -> bool {
        !tokenize(text, CommentSyntax::of(language))
            .iter()
            .any(|token| token.starts_with(|c: char| c.is_alphanumeric() || c == '#'))
    }

    #[test]
    fn test_rust_attribute_not_treated_as_comment() {
        assert!(
            !is_comment("#[derive(Debug)]", Language::Rust),
            "Rust #[derive(Debug)] should not be treated as a comment"
        );
        assert!(
            !is_comment("#![allow(unused)]", Language::Rust),
            "Rust #![allow(unused)] should not be treated as a comment"
        );
        assert!(
            !is_comment("#[cfg(test)]", Language::Rust),
            "Rust #[cfg(test)] should not be treated as a comment"
        );
    }

    #[test]
    fn test_python_hash_treated_as_comment() {
        assert!(
            is_comment("# TODO: fix this", Language::Python),
            "Python # TODO should be treated as a comment"
        );
        assert!(
            is_comment("# a regular comment", Language::Python),
            "Python # comment should be treated as a comment"
        );
    }

    #[test]
    fn test_go_slash_comment_treated_as_comment() {
        assert!(
            is_comment("// this is a comment", Language::Go),
            "Go // comment should be treated as a comment"
        );
        assert!(
            !is_comment("#include <stdio.h>", Language::Go),
            "# should not be a comment in Go"
        );
    }

    #[test]
    fn test_is_comment_language_specific() {
        // Hash is a comment in Ruby and Bash
        assert!(is_comment("# comment", Language::Ruby));
        assert!(is_comment("# comment", Language::Bash));
        assert!(is_comment("# comment", Language::Php));

        // Hash is NOT a comment in C-family or Rust
        assert!(!is_comment("#include <stdio.h>", Language::C));
        assert!(!is_comment("#include <vector>", Language::Cpp));
        assert!(!is_comment("#[derive(Clone)]", Language::Rust));
        assert!(!is_comment("# not a comment", Language::Java));
        assert!(!is_comment("# not a comment", Language::TypeScript));
        assert!(!is_comment("# not a comment", Language::JavaScript));

        // Double-slash is a comment in the C family. In Python it is an operator.
        assert!(is_comment("// comment", Language::Rust));
        assert!(is_comment("// comment", Language::C));
        assert!(!is_comment("// comment", Language::Python));

        // In Bash, `#` starts a comment only at the start of a word
        assert!(!is_comment("$#", Language::Bash));
        assert!(!is_comment("${#names[@]}", Language::Bash));
    }

    /// A fragment inside `#[cfg(test)] mod tests { ... }` must be excluded
    /// when `exclude_tests` is true (the default), and included when false
    /// (mirrors the `omen clones --include-tests` CLI override).
    #[test]
    fn test_cfg_test_fragment_excluded_by_default() {
        let code = r#"
#[cfg(test)]
mod tests {
    fn helper_one() {
        let a = 1;
        let b = 2;
        let c = 3;
        let d = a + b + c;
        let e = d * 2;
        let f = e - 1;
        let g = f + a;
        let h = g - b;
        println!("{}", h);
    }
}
"#;

        let excluding = Analyzer::new().with_min_tokens(10);
        let fragments = excluding.extract_fragments("lib.rs", code.as_bytes());
        assert!(
            fragments.is_empty(),
            "fragment inside #[cfg(test)] should be excluded by default, got {} fragments",
            fragments.len()
        );

        let including = Analyzer::new()
            .with_min_tokens(10)
            .with_exclude_tests(false);
        let fragments = including.extract_fragments("lib.rs", code.as_bytes());
        assert!(
            !fragments.is_empty(),
            "fragment inside #[cfg(test)] should be included with exclude_tests=false"
        );
    }

    /// A whole test FILE (matched by `crate::core::is_test_file`) should be
    /// skipped entirely by default, and analyzed with `--include-tests`.
    #[test]
    fn test_exclude_tests_skips_test_files() {
        let tmp_dir = TempDir::new().unwrap();

        let code = r#"package main

func duplicateHelper() int {
    x := 1
    y := 2
    z := 3
    result := x + y + z
    if result > 5 {
        return result
    }
    return 0
}
"#;
        let file1 = tmp_dir.path().join("a_test.go");
        let file2 = tmp_dir.path().join("b_test.go");
        fs::write(&file1, code).unwrap();
        fs::write(&file2, code).unwrap();

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analyzer = Analyzer::new()
            .with_min_tokens(10)
            .with_similarity_threshold(0.8);
        let analysis = analyzer.analyze(&ctx).unwrap();
        assert_eq!(
            analysis.total_files_scanned, 0,
            "*_test.go files should be skipped by default"
        );
        assert!(analysis.groups.is_empty());

        let including = Analyzer::new()
            .with_min_tokens(10)
            .with_similarity_threshold(0.8)
            .with_exclude_tests(false);
        let analysis = including.analyze(&ctx).unwrap();
        assert_eq!(
            analysis.total_files_scanned, 2,
            "test files should be scanned with exclude_tests=false"
        );
        assert!(!analysis.groups.is_empty());
    }

    /// A production file merely named like a test keyword substring
    /// (`contest.rs`) and a `#[cfg(not(test))]` block must NOT be excluded --
    /// only real test files/modules should be dropped.
    #[test]
    fn test_contest_file_and_cfg_not_test_are_not_excluded() {
        assert!(
            !is_test_file(Path::new("contest.rs")),
            "contest.rs should not be treated as a test file"
        );

        let code = r#"
#[cfg(not(test))]
mod real_impl {
    fn helper_two() {
        let a = 1;
        let b = 2;
        let c = 3;
        let d = a + b + c;
        let e = d * 2;
        let f = e - 1;
        let g = f + a;
        let h = g - b;
        println!("{}", h);
    }
}
"#;
        let analyzer = Analyzer::new().with_min_tokens(10);
        let fragments = analyzer.extract_fragments("lib.rs", code.as_bytes());
        assert!(
            !fragments.is_empty(),
            "#[cfg(not(test))] fragment must not be excluded"
        );
    }

    /// Two identical PRODUCTION functions (outside any #[cfg(test)] module,
    /// in non-test files) must still be detected as a clone when
    /// exclude_tests is at its default of true.
    #[test]
    fn test_exclude_tests_still_detects_production_clones() {
        let tmp_dir = TempDir::new().unwrap();

        let code = r#"pub fn compute_totals() -> i32 {
    let a = 1;
    let b = 2;
    let c = 3;
    let d = a + b + c;
    let e = d * 2;
    let f = e - 1;
    let g = f + a;
    let h = g - b;
    h
}
"#;
        let file1 = tmp_dir.path().join("a.rs");
        let file2 = tmp_dir.path().join("b.rs");
        fs::write(&file1, code).unwrap();
        fs::write(&file2, code).unwrap();

        let config = CoreConfig::default();
        let file_set = FileSet::from_path(tmp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&file_set, &config, Some(tmp_dir.path()));

        let analyzer = Analyzer::new()
            .with_min_tokens(10)
            .with_similarity_threshold(0.8);
        let analysis = analyzer.analyze(&ctx).unwrap();

        assert_eq!(analysis.total_files_scanned, 2);
        assert!(
            !analysis.groups.is_empty(),
            "identical production functions should still be detected as clones"
        );
    }

    #[test]
    fn test_max_nesting_depth_acceptable() {
        let source = include_str!("duplicates.rs");
        let max_nesting = source
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| (l.len() - l.trim_start().len()) / 4)
            .max()
            .unwrap_or(0);
        assert!(
            max_nesting <= 7,
            "duplicates.rs nesting depth {max_nesting} exceeds 7"
        );
    }
}
