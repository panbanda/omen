//! Technical Debt Gradient (TDG) analyzer.
//!
//! Computes a 0-100 score (higher is better) based on:
//! - Structural complexity (the largest cyclomatic complexity of a function)
//! - Semantic complexity (nesting depth)
//! - Code duplication
//! - Coupling (the number of different modules that the file imports)
//! - Documentation coverage (the part of the lines that have a comment)
//! - Consistency (indentation style)
//! - Hotspot (churn x complexity from git history)
//! - Temporal coupling (files that change together)

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::analyzers::{complexity, hotspot, temporal};
use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Language, Result, RowFilter};
use crate::index::build::CodeIndex;
use crate::index::extract::FileSymbols;
use crate::index::model::ImportKind;
use crate::parser::queries::get_comment_node_types;
use crate::parser::{walk_preorder, ParseResult, Parser, Walk};

/// TDG weight configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Weights {
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub structural_complexity: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub semantic_complexity: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub duplication: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub coupling: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub documentation: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub consistency: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub hotspot: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub temporal_coupling: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            structural_complexity: 20.0,
            semantic_complexity: 15.0,
            duplication: 15.0,
            coupling: 15.0,
            documentation: 5.0,
            consistency: 10.0,
            // Hotspot: penalize files that are both highly complex and frequently changed
            hotspot: 10.0,
            // Temporal coupling: penalize files that change together with many others
            temporal_coupling: 10.0,
        }
    }
}

/// TDG threshold configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Thresholds {
    pub max_cyclomatic_complexity: u32,
    pub max_nesting_depth: u32,
    pub max_coupling: u32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            max_cyclomatic_complexity: 30,
            max_nesting_depth: 4,
            max_coupling: 15,
        }
    }
}

/// TDG analyzer.
pub struct Analyzer {
    weights: Weights,
    thresholds: Thresholds,
    max_file_size: Option<u64>,
    precomputed_hotspot: Option<hotspot::Analysis>,
    precomputed_temporal: Option<temporal::Analysis>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            weights: Weights::default(),
            thresholds: Thresholds::default(),
            max_file_size: None,
            precomputed_hotspot: None,
            precomputed_temporal: None,
        }
    }

    pub fn with_weights(mut self, weights: Weights) -> Self {
        self.weights = weights;
        self
    }

    pub fn with_thresholds(mut self, thresholds: Thresholds) -> Self {
        self.thresholds = thresholds;
        self
    }

    pub fn with_max_file_size(mut self, size: u64) -> Self {
        self.max_file_size = Some(size);
        self
    }

    /// Supply pre-computed hotspot analysis results so TDG skips re-running
    /// the hotspot analyzer internally.
    pub fn with_precomputed_hotspot(mut self, analysis: hotspot::Analysis) -> Self {
        self.precomputed_hotspot = Some(analysis);
        self
    }

    /// Supply pre-computed temporal coupling analysis results so TDG skips
    /// re-running the temporal analyzer internally.
    pub fn with_precomputed_temporal(mut self, analysis: temporal::Analysis) -> Self {
        self.precomputed_temporal = Some(analysis);
        self
    }

    /// Analyze a single file and return its TDG score.
    pub fn analyze_file(&self, path: &Path) -> Result<Score> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| crate::core::Error::analysis(format!("Failed to read file: {e}")))?;

        if let Some(max_size) = self.max_file_size {
            if content.len() as u64 > max_size {
                return Err(crate::core::Error::analysis(format!(
                    "File size {} exceeds maximum {}",
                    content.len(),
                    max_size
                )));
            }
        }

        self.analyze_source(&content, path.to_string_lossy().as_ref())
    }

    /// Analyze source code and return its TDG score. The path gives the
    /// language. A file without a language keeps the full points of each
    /// component that needs the syntax.
    pub fn analyze_source(&self, source: &str, file_path: &str) -> Result<Score> {
        let mut penalties = Vec::new();
        let parsed = parse_source(source, file_path);
        // The index of one file does not know a definition of a different
        // file. Thus a sink of the file can be absent from `omen security`.
        let index = parsed.as_ref().map(CodeIndex::of_file);
        let facts = index.as_ref().and_then(|index| index.files.first());
        let structure = parsed.as_ref().map(complexity::structure_of_file);

        let mut score = Score::new();
        score.language = parsed
            .as_ref()
            .map_or(FileLanguage::Unknown, |parsed| parsed.language.into());
        score.confidence = score.language.confidence();
        score.file = file_path.to_string();

        // Analyze each component
        score.structural_complexity = self.analyze_structural_complexity(
            structure.map_or(1, |structure| structure.max_cyclomatic),
            &mut penalties,
        );
        score.semantic_complexity = self.analyze_semantic_complexity(
            structure.map_or(0, |structure| structure.max_nesting),
            &mut penalties,
        );
        score.duplication_ratio = self.analyze_duplication(source, &mut penalties);
        score.coupling_score = self.analyze_coupling(facts.map_or(0, imported_module_count));
        score.doc_coverage = self.analyze_documentation(source, parsed.as_ref());
        score.consistency_score = self.analyze_consistency(source);

        // Check for critical defects
        if let (Some(parsed), Some(index)) = (&parsed, &index) {
            score.critical_defects = critical_defects(parsed, index);
            score.critical_defects_count = score.critical_defects.len() as i32;
            score.has_critical_defects = score.critical_defects_count > 0;
        }

        // Store penalty attributions
        score.penalties_applied = penalties;

        // Calculate final score
        score.calculate_total();

        Ok(score)
    }

    fn analyze_structural_complexity(
        &self,
        cyclomatic: u32,
        penalties: &mut Vec<PenaltyAttribution>,
    ) -> f32 {
        let mut points = self.weights.structural_complexity;

        if cyclomatic > self.thresholds.max_cyclomatic_complexity {
            let excess = (cyclomatic - self.thresholds.max_cyclomatic_complexity) as f32;
            let penalty = excess.min(15.0) * 0.5;
            penalties.push(PenaltyAttribution {
                source_metric: "structural_complexity".to_string(),
                amount: penalty,
                issue: format!("High cyclomatic complexity: {cyclomatic}"),
            });
            points -= penalty;
        }

        points.max(0.0)
    }

    fn analyze_semantic_complexity(
        &self,
        nesting_depth: u32,
        penalties: &mut Vec<PenaltyAttribution>,
    ) -> f32 {
        let mut points = self.weights.semantic_complexity;

        if nesting_depth > self.thresholds.max_nesting_depth {
            let excess = (nesting_depth - self.thresholds.max_nesting_depth) as f32;
            let penalty = excess.min(10.0);
            penalties.push(PenaltyAttribution {
                source_metric: "semantic_complexity".to_string(),
                amount: penalty,
                issue: format!("Deep nesting: {nesting_depth} levels"),
            });
            points -= penalty;
        }

        points.max(0.0)
    }

    fn analyze_duplication(&self, source: &str, penalties: &mut Vec<PenaltyAttribution>) -> f32 {
        let mut points = self.weights.duplication;
        let ratio = self.estimate_duplication_ratio(source);

        if ratio > 0.1 {
            let penalty = (ratio * 20.0).min(20.0);
            penalties.push(PenaltyAttribution {
                source_metric: "duplication".to_string(),
                amount: penalty,
                issue: format!("Code duplication: {:.1}%", ratio * 100.0),
            });
            points -= penalty;
        }

        points.max(0.0)
    }

    fn analyze_coupling(&self, import_count: usize) -> f32 {
        let base_score = self.weights.coupling;
        if import_count > 20 {
            let penalty = ((import_count - 20) as f32 * 0.2).min(10.0);
            (base_score - penalty).max(0.0)
        } else {
            base_score
        }
    }

    fn analyze_documentation(&self, source: &str, parsed: Option<&ParseResult>) -> f32 {
        let total_lines = source.lines().count();
        if total_lines == 0 {
            return self.weights.documentation;
        }

        let coverage = parsed.map_or(0, comment_line_count) as f32 / total_lines as f32;
        (coverage * self.weights.documentation).min(self.weights.documentation)
    }

    fn analyze_consistency(&self, source: &str) -> f32 {
        let lines: Vec<&str> = source.lines().collect();
        if lines.is_empty() {
            return self.weights.consistency;
        }

        let mut tab_count = 0;
        let mut space_count = 0;

        for line in &lines {
            if line.starts_with('\t') {
                tab_count += 1;
            } else if line.starts_with("    ") || line.starts_with("  ") {
                space_count += 1;
            }
        }

        let total_indented = tab_count + space_count;
        if total_indented == 0 {
            return self.weights.consistency;
        }

        let consistency = if tab_count > space_count {
            tab_count as f32 / total_indented as f32
        } else {
            space_count as f32 / total_indented as f32
        };

        consistency * self.weights.consistency
    }

    fn estimate_duplication_ratio(&self, source: &str) -> f32 {
        let lines: Vec<&str> = source
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("/*"))
            .collect();

        if lines.len() < 3 {
            return 0.0;
        }

        let mut line_counts: HashMap<&str, usize> = HashMap::new();
        for line in &lines {
            if line.len() > 10 {
                *line_counts.entry(*line).or_insert(0) += 1;
            }
        }

        let duplicates: usize = line_counts
            .values()
            .filter(|&&count| count > 1)
            .map(|&count| count - 1)
            .sum();

        duplicates as f32 / lines.len() as f32
    }

    /// Compute per-file hotspot scores using git history analysis.
    /// Returns a map of file path -> hotspot score (0.0-1.0, where 1.0 is worst).
    /// Uses precomputed results when available, otherwise runs the hotspot analyzer.
    fn compute_hotspot_scores(&self, ctx: &AnalysisContext<'_>) -> HashMap<String, f32> {
        let mut scores = HashMap::new();

        let analysis = if let Some(ref precomputed) = self.precomputed_hotspot {
            Some(precomputed.clone())
        } else {
            let hotspot_analyzer = hotspot::Analyzer::new();
            hotspot_analyzer.analyze(ctx).ok()
        };

        if let Some(analysis) = analysis {
            for hs in analysis.hotspots {
                scores.insert(hs.file, hs.score as f32);
            }
        }

        scores
    }

    /// Compute per-file temporal coupling scores using git history.
    /// Returns a map of file path -> coupling score (0.0-1.0, where 1.0 = many couplings).
    /// Uses precomputed results when available, otherwise runs the temporal analyzer.
    fn compute_temporal_scores(&self, ctx: &AnalysisContext<'_>) -> HashMap<String, f32> {
        let mut scores = HashMap::new();

        let analysis = if let Some(ref precomputed) = self.precomputed_temporal {
            Some(precomputed.clone())
        } else {
            let temporal_analyzer = temporal::Analyzer::new().without_dependencies();
            temporal_analyzer.analyze(ctx).ok()
        };

        if let Some(analysis) = analysis {
            let mut coupling_counts: HashMap<String, usize> = HashMap::new();
            for coupling in &analysis.couplings {
                *coupling_counts.entry(coupling.file_a.clone()).or_insert(0) += 1;
                *coupling_counts.entry(coupling.file_b.clone()).or_insert(0) += 1;
            }

            if let Some(&max_count) = coupling_counts.values().max() {
                if max_count > 0 {
                    for (file, count) in coupling_counts {
                        scores.insert(file, count as f32 / max_count as f32);
                    }
                }
            }
        }

        scores
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "tdg"
    }

    fn description(&self) -> &'static str {
        "Calculate Technical Debt Gradient scores (0-100 per file)"
    }

    /// The hotspot rank and the temporal coupling of a file come from the
    /// other files.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            let mut files = std::mem::take(&mut analysis.files);
            files.retain(|row| selection.contains(&row.file));
            *analysis = aggregate_project_score(files);
        })
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        // Run hotspot analysis to get per-file hotspot scores (requires git history)
        let hotspot_scores = self.compute_hotspot_scores(ctx);

        // Run temporal coupling analysis to get per-file coupling counts
        let temporal_scores = self.compute_temporal_scores(ctx);

        let scores: Vec<Score> = ctx
            .files
            .files()
            .par_iter()
            .filter_map(|path| {
                let content = String::from_utf8(ctx.read_file(path).ok()?).ok()?;

                if self
                    .max_file_size
                    .is_some_and(|max_size| content.len() as u64 > max_size)
                {
                    return None;
                }

                let file_path = path
                    .strip_prefix(ctx.root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .to_string();

                if let Ok(mut score) = self.analyze_source(&content, &file_path) {
                    // Apply hotspot score (higher hotspot = more risk = lower score)
                    // Hotspot score ranges 0-1, where 1 is worst (critical hotspot)
                    if let Some(&hs) = hotspot_scores.get(&file_path) {
                        // Invert: hotspot 0 = full points, hotspot 1 = 0 points
                        score.hotspot_score = self.weights.hotspot * (1.0 - hs);
                    } else {
                        // No hotspot data means no penalty (file may be new or not in git)
                        score.hotspot_score = self.weights.hotspot;
                    }

                    // Apply temporal coupling score (more couplings = more risk = lower score)
                    if let Some(&tc) = temporal_scores.get(&file_path) {
                        // tc is a 0-1 normalized score where 1 = many couplings
                        score.temporal_coupling_score = self.weights.temporal_coupling * (1.0 - tc);
                    } else {
                        // No coupling data means full points
                        score.temporal_coupling_score = self.weights.temporal_coupling;
                    }

                    // Recalculate total with updated scores
                    score.calculate_total();
                    Some(score)
                } else {
                    None
                }
            })
            .collect();

        Ok(aggregate_project_score(scores))
    }
}

/// The critical defects of the file, in the order of their lines. The test code
/// of the file, which the shared rule of `index::test_code` gives, has no
/// critical defect.
fn critical_defects(parsed: &ParseResult, index: &CodeIndex) -> Vec<CriticalDefect> {
    let in_test = |byte| {
        index
            .files
            .first()
            .is_some_and(|facts| facts.is_test_at(byte))
    };
    let mut found = defect_nodes(parsed, in_test);
    found.extend(critical_sinks(parsed, index));
    found.sort_unstable();
    let lines: Vec<&[u8]> = parsed.source.split(|byte| *byte == b'\n').collect();
    found
        .into_iter()
        .map(|place| CriticalDefect {
            line: place.row as u32 + 1,
            kind: place.kind.to_string(),
            text: lines
                .get(place.row)
                .map(|line| defect_text(&String::from_utf8_lossy(line)))
                .unwrap_or_default(),
        })
        .collect()
}

/// The largest number of characters in the text of a defect.
const DEFECT_TEXT_CHARACTERS: usize = 200;

/// The line without the white space around it. A longer line ends with `...`.
fn defect_text(line: &str) -> String {
    let line = line.trim();
    match line.char_indices().nth(DEFECT_TEXT_CHARACTERS) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_string(),
    }
}

/// The place of a critical defect. The row starts at 0.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DefectPlace {
    row: usize,
    column: usize,
    kind: &'static str,
}

/// Walk the AST to find critical defect nodes.
///
/// Each language defines dangerous patterns (e.g. `.unwrap()` in Rust,
/// `panic()` in Go). Only actual calls/invocations are matched --
/// string literals, comments, and attributes are structurally distinct
/// node types in the AST and are never matched.
fn defect_nodes(parsed: &ParseResult, in_test: impl Fn(usize) -> bool) -> Vec<DefectPlace> {
    let mut found = Vec::new();
    walk_preorder(parsed.root_node(), |node| {
        let defect = match_defect_node(&node, &parsed.source, parsed.language);
        if let Some((kind, at)) = defect.filter(|_| !in_test(node.start_byte())) {
            found.push(DefectPlace {
                row: at.row,
                column: at.column,
                kind,
            });
            // Don't go into children of a matched node to avoid double-counting
            return Walk::SkipChildren;
        }
        Walk::Children
    });
    found
}

/// The number of different modules that the file imports. The declaration of a
/// Rust module file is not an import.
fn imported_module_count(facts: &FileSymbols) -> usize {
    facts
        .imports
        .iter()
        .filter(|binding| binding.kind != ImportKind::ModuleDeclaration)
        .map(|binding| {
            // `use A\B\C;` of PHP names the class `C`, as `import a.b.C;` of
            // Java does. The module path of the PHP binding is `A\B`.
            let class = (facts.language == Language::Php)
                .then_some(binding.imported_name.as_deref())
                .flatten();
            (binding.module_path.as_str(), class)
        })
        .collect::<BTreeSet<_>>()
        .len()
}

/// The number of lines that have a part of a comment or of a Python docstring.
/// The rule is the same for each language. A shebang line is not a comment.
fn comment_line_count(parsed: &ParseResult) -> usize {
    let kinds = get_comment_node_types(parsed.language);
    let mut count = 0;
    let mut next_row = 0;
    walk_preorder(parsed.root_node(), |node| {
        let is_comment = kinds.contains(&node.kind())
            && !(node.start_byte() == 0 && parsed.source.starts_with(b"#!"));
        let is_docstring = parsed.language == Language::Python && is_docstring(node);
        if !is_comment && !is_docstring {
            return Walk::Children;
        }
        let first = node.start_position().row.max(next_row);
        let end = node.end_position();
        // A Rust doc comment includes the line break.
        let after = end.row + usize::from(end.column > 0);
        if after > first {
            count += after - first;
            next_row = after;
        }
        Walk::SkipChildren
    });
    count
}

/// The node is the string that starts a Python module, class, or function.
fn is_docstring(node: tree_sitter::Node<'_>) -> bool {
    if node.kind() != "string" {
        return false;
    }
    let Some(statement) = node.parent().filter(|parent| {
        parent.kind() == "expression_statement" && parent.named_child_count() == 1
    }) else {
        return false;
    };
    let mut before = statement.prev_named_sibling();
    while let Some(comment) = before.filter(|sibling| sibling.kind() == "comment") {
        before = comment.prev_named_sibling();
    }
    before.is_none()
        && statement.parent().is_some_and(|body| match body.kind() {
            "module" => true,
            "block" => body.parent().is_some_and(|owner| {
                matches!(owner.kind(), "function_definition" | "class_definition")
            }),
            _ => false,
        })
}

/// The kind of a critical defect, and the position that names it.
type Defect = Option<(&'static str, tree_sitter::Point)>;

/// The critical defect that a single AST node is, for the given language.
fn match_defect_node(node: &tree_sitter::Node, source: &[u8], language: Language) -> Defect {
    match language {
        Language::Rust => match_rust_defect(node, source),
        Language::Go => match_call_to(node, source, "identifier", &["panic"])
            .then(|| ("panic", node.start_position())),
        Language::Java => {
            match_java_defect(node, source).then(|| ("system_exit", node.start_position()))
        }
        _ => None,
    }
}

/// Rust: `.unwrap()` (zero-arg method call) and `panic!` macro. The position of
/// an `.unwrap()` is that of its name, because a chain can have many lines.
fn match_rust_defect(node: &tree_sitter::Node, source: &[u8]) -> Defect {
    if node.kind() == "call_expression" {
        let field = node
            .child_by_field_name("function")
            .filter(|function| function.kind() == "field_expression")?
            .child_by_field_name("field")
            .filter(|field| field.utf8_text(source).ok() == Some("unwrap"))?;
        let arguments = node.child_by_field_name("arguments")?;
        return (arguments.named_child_count() == 0).then(|| ("unwrap", field.start_position()));
    }
    if node.kind() == "macro_invocation" {
        let name = node.child_by_field_name("macro")?;
        return (name.utf8_text(source).ok() == Some("panic"))
            .then(|| ("panic", node.start_position()));
    }
    None
}

/// Match a `call_expression` whose function is a specific identifier.
/// Works for Go (`panic`), Python (`eval`, `exec`), JS/TS (`eval`), C/C++ (`gets`, `system`).
fn match_call_to(node: &tree_sitter::Node, source: &[u8], func_kind: &str, names: &[&str]) -> bool {
    if node.kind() != "call_expression" && node.kind() != "call" {
        return false;
    }
    if let Some(func) = node
        .child_by_field_name("function")
        .or_else(|| node.child_by_field_name("method"))
    {
        if func.kind() == func_kind {
            if let Ok(text) = func.utf8_text(source) {
                return names.contains(&text);
            }
        }
    }
    false
}

/// Java: `System.exit()` -- method_invocation with object `System` and name `exit`.
fn match_java_defect(node: &tree_sitter::Node, source: &[u8]) -> bool {
    if node.kind() != "method_invocation" {
        return false;
    }
    if let Some(name) = node.child_by_field_name("name") {
        if name.utf8_text(source).ok() != Some("exit") {
            return false;
        }
    } else {
        return false;
    }
    if let Some(object) = node.child_by_field_name("object") {
        if object.utf8_text(source).ok() == Some("System") {
            return true;
        }
    }
    false
}

/// The sinks of the security categories that are critical defects. The sink
/// table of `index::security` gives the sinks. A command with literal arguments is not
/// a defect, and a sink in test code is not a defect. An `unsafe` block is a fact of
/// `security`, and it is not a defect.
fn critical_sinks(parsed: &ParseResult, index: &CodeIndex) -> Vec<DefectPlace> {
    crate::index::security::find_sinks(std::slice::from_ref(parsed), &index.files)
        .iter()
        .filter(|sink| sink.category.is_critical_defect() && !sink.flags.in_test)
        .filter(|sink| {
            !(sink.category == crate::index::security::SinkCategory::CommandExecution
                && sink.flags.constant_argument)
        })
        .filter(|sink| sink.callee_text != "unsafe")
        .map(|sink| DefectPlace {
            row: (sink.range.start_line as usize).saturating_sub(1),
            column: sink.range.start_column as usize,
            kind: sink.category.name(),
        })
        .collect()
}

// Types

/// The language of a file in the output. The names do not change when a
/// grammar gets its own `core::Language`: TSX and JSX are `typescript`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileLanguage {
    /// The path has no language, or omen cannot parse the file.
    #[default]
    Unknown,
    Rust,
    Go,
    Python,
    JavaScript,
    TypeScript,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Php,
    Bash,
}

impl From<Language> for FileLanguage {
    fn from(language: Language) -> Self {
        match language {
            Language::Rust => Self::Rust,
            Language::Go => Self::Go,
            Language::Python => Self::Python,
            Language::JavaScript => Self::JavaScript,
            Language::TypeScript | Language::Tsx | Language::Jsx => Self::TypeScript,
            Language::Java => Self::Java,
            Language::C => Self::C,
            Language::Cpp => Self::Cpp,
            Language::CSharp => Self::CSharp,
            Language::Ruby => Self::Ruby,
            Language::Php => Self::Php,
            Language::Bash => Self::Bash,
        }
    }
}

impl FileLanguage {
    pub fn confidence(&self) -> f32 {
        if *self == Self::Unknown {
            0.5
        } else {
            0.95
        }
    }
}

/// Parses the source with the grammar of its path.
fn parse_source(source: &str, file_path: &str) -> Option<ParseResult> {
    let path = Path::new(file_path);
    let language = Language::detect_with_content(path, source.as_bytes())?;
    Parser::new().parse(source.as_bytes(), language, path).ok()
}

/// Letter grade from A+ to F.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grade {
    #[serde(rename = "A+")]
    APlus,
    A,
    #[serde(rename = "A-")]
    AMinus,
    #[serde(rename = "B+")]
    BPlus,
    B,
    #[serde(rename = "B-")]
    BMinus,
    #[serde(rename = "C+")]
    CPlus,
    C,
    #[serde(rename = "C-")]
    CMinus,
    D,
    F,
}

impl Grade {
    pub fn from_score(score: f32) -> Self {
        match score {
            s if s >= 97.0 => Self::APlus,
            s if s >= 93.0 => Self::A,
            s if s >= 90.0 => Self::AMinus,
            s if s >= 87.0 => Self::BPlus,
            s if s >= 83.0 => Self::B,
            s if s >= 80.0 => Self::BMinus,
            s if s >= 77.0 => Self::CPlus,
            s if s >= 73.0 => Self::C,
            s if s >= 70.0 => Self::CMinus,
            s if s >= 60.0 => Self::D,
            _ => Self::F,
        }
    }

    pub fn to_char(&self) -> char {
        match self {
            Self::APlus | Self::A | Self::AMinus => 'A',
            Self::BPlus | Self::B | Self::BMinus => 'B',
            Self::CPlus | Self::C | Self::CMinus => 'C',
            Self::D => 'D',
            Self::F => 'F',
        }
    }
}

/// Penalty attribution tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PenaltyAttribution {
    pub source_metric: String,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub amount: f32,
    pub issue: String,
}

/// A pattern that makes the score of its file 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CriticalDefect {
    /// The line of the pattern, from 1.
    pub line: u32,
    /// `unwrap`, `panic`, `system_exit`, or the category of the sink that
    /// `security` gives, for example `code_evaluation`.
    pub kind: String,
    /// The source line without the white space around it.
    pub text: String,
}

/// TDG score for a single file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Score {
    // Component scores
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub structural_complexity: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub semantic_complexity: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub duplication_ratio: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub coupling_score: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub doc_coverage: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub consistency_score: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub hotspot_score: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub temporal_coupling_score: f32,
    /// Not a component of the score. The value is always 0.
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub entropy_score: f32,

    // Aggregated score and grade
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub total: f32,
    pub grade: Grade,

    // Metadata
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub confidence: f32,
    pub language: FileLanguage,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file: String,
    pub critical_defects_count: i32,
    pub has_critical_defects: bool,
    /// Each critical defect, in the order of the lines. The list is absent
    /// when the file has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub critical_defects: Vec<CriticalDefect>,
    /// Why `total` is 0 when the components are not 0. The text is absent when
    /// `total` is the sum of the components.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_reason: Option<String>,

    // Penalty tracking
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub penalties_applied: Vec<PenaltyAttribution>,
}

impl Default for Score {
    fn default() -> Self {
        Self::new()
    }
}

impl Score {
    pub fn new() -> Self {
        Self {
            structural_complexity: 20.0,
            semantic_complexity: 15.0,
            duplication_ratio: 15.0,
            coupling_score: 15.0,
            doc_coverage: 5.0,
            consistency_score: 10.0,
            // Hotspot and temporal scores are set during analyze() from git history
            // Default to max (no penalty) for files without git data
            hotspot_score: 10.0,
            temporal_coupling_score: 10.0,
            entropy_score: 0.0,
            total: 100.0,
            grade: Grade::APlus,
            confidence: 1.0,
            language: FileLanguage::Unknown,
            file: String::new(),
            critical_defects_count: 0,
            has_critical_defects: false,
            critical_defects: Vec::new(),
            total_reason: None,
            penalties_applied: Vec::new(),
        }
    }

    pub fn calculate_total(&mut self) {
        // Clamp individual components
        self.structural_complexity = self.structural_complexity.clamp(0.0, 20.0);
        self.semantic_complexity = self.semantic_complexity.clamp(0.0, 15.0);
        self.duplication_ratio = self.duplication_ratio.clamp(0.0, 15.0);
        self.coupling_score = self.coupling_score.clamp(0.0, 15.0);
        self.doc_coverage = self.doc_coverage.clamp(0.0, 5.0);
        self.consistency_score = self.consistency_score.clamp(0.0, 10.0);
        self.hotspot_score = self.hotspot_score.clamp(0.0, 10.0);
        self.temporal_coupling_score = self.temporal_coupling_score.clamp(0.0, 10.0);

        // The largest values of the components add up to 100.
        self.total = self.structural_complexity
            + self.semantic_complexity
            + self.duplication_ratio
            + self.coupling_score
            + self.doc_coverage
            + self.consistency_score
            + self.hotspot_score
            + self.temporal_coupling_score;

        // Auto-fail if critical defects detected
        if self.has_critical_defects {
            self.total = 0.0;
            self.grade = Grade::F;
            self.total_reason = Some(self.defect_reason());
        } else {
            self.grade = Grade::from_score(self.total);
            self.total_reason = None;
        }
    }

    /// The sentence that tells why the total is 0.
    fn defect_reason(&self) -> String {
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for defect in &self.critical_defects {
            *kinds.entry(&defect.kind).or_default() += 1;
        }
        let kinds: Vec<String> = kinds
            .into_iter()
            .map(|(kind, count)| format!("{count} {kind}"))
            .collect();
        let count = self.critical_defects_count;
        let noun = if count == 1 { "defect" } else { "defects" };
        let detail = if kinds.is_empty() {
            String::new()
        } else {
            format!(" ({})", kinds.join(", "))
        };
        format!(
            "The score is 0 because the file has {count} critical {noun}{detail}, \
             not because of its components."
        )
    }
}

/// Project-level TDG analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub files: Vec<Score>,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub average_score: f32,
    pub average_grade: Grade,
    pub total_files: usize,
    pub language_distribution: HashMap<FileLanguage, usize>,
    pub grade_distribution: HashMap<String, usize>,
}

/// Puts the file with the lowest score first: a low score is much debt. The
/// path breaks a tie.
fn rank_scores(scores: &mut [Score]) {
    scores.sort_by(|left, right| {
        left.total
            .total_cmp(&right.total)
            .then_with(|| left.file.cmp(&right.file))
    });
}

fn aggregate_project_score(scores: Vec<Score>) -> Analysis {
    let total_files = scores.len();

    let average_score = if total_files > 0 {
        let sum: f32 = scores.iter().map(|s| s.total).sum();
        sum / total_files as f32
    } else {
        0.0
    };

    let mut lang_dist: HashMap<FileLanguage, usize> = HashMap::new();
    let mut grade_dist: HashMap<String, usize> = HashMap::new();

    for score in &scores {
        *lang_dist.entry(score.language).or_insert(0) += 1;
        let grade_key = format!("{:?}", score.grade);
        *grade_dist.entry(grade_key).or_insert(0) += 1;
    }

    let mut scores = scores;
    rank_scores(&mut scores);
    Analysis {
        files: scores,
        average_score,
        average_grade: Grade::from_score(average_score),
        total_files,
        language_distribution: lang_dist,
        grade_distribution: grade_dist,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The critical defects of a source in a production file of the language.
    fn detect_critical_defects(source: &str, language: Language) -> (i32, bool) {
        let file = language.glob_patterns()[0].replace("**/*", "a");
        let score = Analyzer::new().analyze_source(source, &file).unwrap();
        (score.critical_defects_count, score.has_critical_defects)
    }

    #[test]
    fn test_count_defect_nodes_in_deeply_nested_source() {
        use crate::parser::deep;
        let counts = deep::on_small_stack(|| {
            for (_, parsed) in deep::parsed_deep_sources() {
                defect_nodes(parsed, |_| false);
                comment_line_count(parsed);
            }
            let code = format!(
                "fn f() {{ {}x.unwrap(){}; }}\n",
                "(".repeat(deep::DEPTH),
                ")".repeat(deep::DEPTH)
            );
            let parsed = crate::parser::Parser::new()
                .parse(
                    code.as_bytes(),
                    crate::core::Language::Rust,
                    Path::new("a.rs"),
                )
                .unwrap();
            defect_nodes(&parsed, |_| false).len()
        });
        assert_eq!(counts, 1);
    }

    /// The line, the kind, and the text of each critical defect.
    fn defect_rows(source: &str, file: &str) -> Vec<(u32, String, String)> {
        let score = Analyzer::new().analyze_source(source, file).unwrap();
        assert_eq!(
            score.critical_defects_count as usize,
            score.critical_defects.len(),
            "{file}"
        );
        score
            .critical_defects
            .into_iter()
            .map(|defect| (defect.line, defect.kind, defect.text))
            .collect()
    }

    #[test]
    fn test_each_critical_defect_has_its_line_its_kind_and_its_text_in_each_language() {
        let cases = [
            (
                "a.rs",
                "fn f(x: Option<u8>) -> u8 {\n    x\n        .unwrap()\n}\n\nfn g() {\n    panic!(\"no\");\n}\n",
                vec![(3, "unwrap", ".unwrap()"), (7, "panic", "panic!(\"no\");")],
            ),
            (
                "a.go",
                "package p\n\nfunc f() {\n\tpanic(\"no\")\n}\n",
                vec![(4, "panic", "panic(\"no\")")],
            ),
            (
                "A.java",
                "class A {\n    void f() {\n        System.exit(1);\n    }\n}\n",
                vec![(3, "system_exit", "System.exit(1);")],
            ),
            (
                "a.py",
                "def f(x):\n    return eval(x)\n",
                vec![(2, "code_evaluation", "return eval(x)")],
            ),
            (
                "a.js",
                "export function f(x) {\n  return eval(x);\n}\n",
                vec![(2, "code_evaluation", "return eval(x);")],
            ),
            (
                "a.jsx",
                "export function f(x) {\n  return eval(x);\n}\n",
                vec![(2, "code_evaluation", "return eval(x);")],
            ),
            (
                "a.ts",
                "export function f(x: string) {\n  return eval(x);\n}\n",
                vec![(2, "code_evaluation", "return eval(x);")],
            ),
            (
                "a.tsx",
                "export function f(x: string) {\n  return eval(x);\n}\n",
                vec![(2, "code_evaluation", "return eval(x);")],
            ),
            (
                "a.rb",
                "def f(x)\n  eval(x)\nend\n",
                vec![(2, "code_evaluation", "eval(x)")],
            ),
            (
                "a.php",
                "<?php\nfunction f($x) {\n    return eval($x);\n}\n",
                vec![(3, "code_evaluation", "return eval($x);")],
            ),
            (
                "a.c",
                "#include <stdio.h>\nvoid f(char *b) {\n    gets(b);\n}\n",
                vec![(3, "memory_unsafe", "gets(b);")],
            ),
            (
                "a.cpp",
                "#include <cstdlib>\nvoid f(const char *b) {\n    system(b);\n}\n",
                vec![(3, "command_execution", "system(b);")],
            ),
            (
                "A.cs",
                "using System.Diagnostics;\nclass A {\n    void F(string x) {\n        Process.Start(x);\n    }\n}\n",
                vec![(4, "command_execution", "Process.Start(x);")],
            ),
            (
                "a.sh",
                "f() {\n  eval \"$1\"\n}\n",
                vec![(2, "code_evaluation", "eval \"$1\"")],
            ),
        ];
        for (file, source, expected) in cases {
            let expected: Vec<(u32, String, String)> = expected
                .into_iter()
                .map(|(line, kind, text)| (line, kind.to_string(), text.to_string()))
                .collect();
            assert_eq!(defect_rows(source, file), expected, "{file}");
        }
    }

    #[test]
    fn test_the_defects_are_in_the_order_of_the_lines() {
        let source = "use std::process::Command;\n\nfn f(name: &str) {\n    Command::new(name).spawn().unwrap();\n    panic!(\"no\");\n}\n";
        let rows = defect_rows(source, "a.rs");
        let kinds: Vec<(u32, &str)> = rows.iter().map(|row| (row.0, row.1.as_str())).collect();
        assert_eq!(
            kinds,
            [(4, "command_execution"), (4, "unwrap"), (5, "panic")]
        );
    }

    #[test]
    fn test_a_long_line_of_a_defect_is_cut_and_says_so() {
        let source = format!("fn f() {{ g(\"{}\").unwrap(); }}\n", "\u{e9}".repeat(300));
        let rows = defect_rows(&source, "a.rs");
        assert_eq!(rows[0].2.chars().count(), DEFECT_TEXT_CHARACTERS + 3);
        assert!(rows[0].2.ends_with("..."));
    }

    #[test]
    fn test_the_score_says_why_it_is_zero() {
        let reason = |source: &str| {
            Analyzer::new()
                .analyze_source(source, "a.rs")
                .unwrap()
                .total_reason
        };
        assert_eq!(
            reason("fn f() { a().unwrap(); b().unwrap(); panic!(); }\n").as_deref(),
            Some(
                "The score is 0 because the file has 3 critical defects (1 panic, 2 unwrap), \
                 not because of its components."
            )
        );
        assert_eq!(
            reason("fn f() { a().unwrap(); }\n").as_deref(),
            Some(
                "The score is 0 because the file has 1 critical defect (1 unwrap), \
                 not because of its components."
            )
        );
        assert_eq!(reason("fn f() {}\n"), None);
        let clean = serde_json::to_value(
            Analyzer::new()
                .analyze_source("fn f() {}\n", "a.rs")
                .unwrap(),
        )
        .unwrap();
        assert!(clean.get("critical_defects").is_none());
        assert!(clean.get("total_reason").is_none());
        assert_eq!(clean["critical_defects_count"], 0);
    }

    #[test]
    fn test_default_weights() {
        let weights = Weights::default();
        let total = weights.structural_complexity
            + weights.semantic_complexity
            + weights.duplication
            + weights.coupling
            + weights.documentation
            + weights.consistency
            + weights.hotspot
            + weights.temporal_coupling;
        // All weights sum to 100: 20 + 15 + 15 + 15 + 5 + 10 + 10 + 10
        assert_eq!(total, 100.0);
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new().with_max_file_size(1024 * 1024);
        assert_eq!(analyzer.max_file_size, Some(1024 * 1024));
    }

    #[test]
    fn test_each_extension_of_a_language_has_a_language() {
        let languages = [
            (Language::Go, FileLanguage::Go),
            (Language::Rust, FileLanguage::Rust),
            (Language::Python, FileLanguage::Python),
            (Language::TypeScript, FileLanguage::TypeScript),
            (Language::JavaScript, FileLanguage::JavaScript),
            (Language::Tsx, FileLanguage::TypeScript),
            (Language::Jsx, FileLanguage::TypeScript),
            (Language::Java, FileLanguage::Java),
            (Language::C, FileLanguage::C),
            (Language::Cpp, FileLanguage::Cpp),
            (Language::CSharp, FileLanguage::CSharp),
            (Language::Ruby, FileLanguage::Ruby),
            (Language::Php, FileLanguage::Php),
            (Language::Bash, FileLanguage::Bash),
        ];
        for (language, expected) in languages {
            for pattern in language.glob_patterns() {
                let file = pattern.replace("**/*", "a");
                let score = Analyzer::new().analyze_source("", &file).unwrap();
                assert_eq!(score.language, expected, "{file}");
            }
        }
        let text = Analyzer::new().analyze_source("", "a.txt").unwrap();
        assert_eq!(text.language, FileLanguage::Unknown);
    }

    #[test]
    fn test_the_extension_does_not_change_the_critical_defects() {
        let cases: &[(&str, &[&str])] = &[
            (
                "export function r(x) { return eval(x); }\n",
                &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"],
            ),
            ("def r(x):\n    return eval(x)\n", &["py", "pyi"]),
            ("def r(x)\n  eval(x)\nend\n", &["rb", "rake", "gemspec"]),
            (
                "#include <stdio.h>\nvoid r(char *b) { gets(b); }\n",
                &["c", "h", "cpp", "cc", "cxx", "hpp", "hxx", "hh"],
            ),
            ("r() {\n  eval \"$1\"\n}\n", &["sh", "bash"]),
        ];
        for (source, extensions) in cases {
            for extension in *extensions {
                let score = Analyzer::new()
                    .analyze_source(source, &format!("a.{extension}"))
                    .unwrap();
                assert_eq!(score.critical_defects_count, 1, "{extension}");
                assert_eq!(score.grade, Grade::F, "{extension}");
            }
        }
    }

    #[test]
    fn test_the_path_and_not_a_name_makes_go_test_code() {
        let defects = |source: &str, file: &str| {
            Analyzer::new()
                .analyze_source(source, file)
                .unwrap()
                .critical_defects_count
        };
        let production =
            "package p\n\n// func Test is a comment.\nfunc TestConn() bool {\n\tpanic(\"x\")\n}\n";
        assert_eq!(defects(production, "conn.go"), 1);
        let helper = "package p\n\nfunc must() {\n\tpanic(\"x\")\n}\n";
        assert_eq!(defects(helper, "conn_test.go"), 0);
        assert_eq!(defects(helper, "conn.go"), 1);
    }

    #[test]
    fn test_the_test_code_of_each_defect_language_has_no_critical_defect() {
        // One defect in production code and one in test code.
        let cases = [
            (
                "a.rs",
                "fn f(x: Option<u8>) -> u8 { x.unwrap() }\n#[cfg(test)]\nmod tests { fn t() { panic!() } }\n",
            ),
            (
                "A.java",
                "class A { void f() { System.exit(1); } }\nclass T { @Test void t() { System.exit(1); } }\n",
            ),
            (
                "a.rb",
                "def f(x)\n  eval(x)\nend\nclass T < Minitest::Test\n  def test_f(x)\n    eval(x)\n  end\nend\n",
            ),
        ];
        for (file, source) in cases {
            let score = Analyzer::new().analyze_source(source, file).unwrap();
            assert_eq!(score.critical_defects_count, 1, "{file}");
        }
    }

    #[test]
    fn test_language_confidence() {
        assert_eq!(FileLanguage::Rust.confidence(), 0.95);
        assert_eq!(FileLanguage::Unknown.confidence(), 0.5);
    }

    #[test]
    fn test_grade_from_score() {
        assert_eq!(Grade::from_score(100.0), Grade::APlus);
        assert_eq!(Grade::from_score(95.0), Grade::A);
        assert_eq!(Grade::from_score(85.0), Grade::B);
        assert_eq!(Grade::from_score(75.0), Grade::C);
        assert_eq!(Grade::from_score(65.0), Grade::D);
        assert_eq!(Grade::from_score(50.0), Grade::F);
    }

    #[test]
    fn test_grade_to_char() {
        assert_eq!(Grade::APlus.to_char(), 'A');
        assert_eq!(Grade::B.to_char(), 'B');
        assert_eq!(Grade::CMinus.to_char(), 'C');
        assert_eq!(Grade::D.to_char(), 'D');
        assert_eq!(Grade::F.to_char(), 'F');
    }

    #[test]
    fn test_score_calculation() {
        let mut score = Score::new();
        score.calculate_total();
        // Score is 100.0 with all components at their default max values
        // (20 + 15 + 15 + 15 + 5 + 10 + 10 + 10 = 100)
        assert_eq!(score.total, 100.0);
        assert_eq!(score.grade, Grade::APlus);
    }

    #[test]
    fn test_score_with_penalties() {
        let mut score = Score::new();
        score.structural_complexity = 10.0; // -10 penalty
        score.semantic_complexity = 10.0; // -5 penalty
        score.calculate_total();
        assert!(score.total < 100.0);
    }

    #[test]
    fn test_analyze_simple_source() {
        let analyzer = Analyzer::new();
        let source = r#"
fn main() {
    println!("Hello, world!");
}
"#;
        let result = analyzer.analyze_source(source, "test.rs").unwrap();
        assert!(result.total > 0.0);
        assert!(result.total <= 100.0);
    }

    #[test]
    fn test_analyze_complex_source() {
        let analyzer = Analyzer::new();
        let source = r#"
fn complex() {
    if true {
        if true {
            if true {
                if true {
                    if true {
                        println!("deep");
                    }
                }
            }
        }
    }
}
"#;
        let result = analyzer.analyze_source(source, "test.rs").unwrap();
        // Deep nesting should reduce semantic complexity
        assert!(result.semantic_complexity < 15.0);
    }

    /// The file name and three sources of each language: a function with 40
    /// `if` statements, 40 functions with one `if` statement, and a function
    /// that has the words of 40 statements only in a comment and in a string.
    fn structural_cases() -> Vec<(&'static str, String, String, String)> {
        let case =
            |file, before: &str, function: &str, branch: &str, comment: &str, after: &str| {
                let one =
                    |name: &str, body: &str| function.replace("NAME", name).replace("BODY", body);
                let words = "if (a) for (b) while (c) select x && y || z case 1";
                let quiet = format!(
                    "{}{}",
                    format!("{comment} {words}\n").repeat(40),
                    branch
                        .replace("COND", "x")
                        .replace("TEXT", &words.repeat(40))
                );
                let ifs = branch.replace("TEXT", "t");
                (
                    file,
                    format!("{before}{}{after}", one("f", &ifs.repeat(40))),
                    format!(
                        "{before}{}{after}",
                        (0..40)
                            .map(|n| one(&format!("f{n}"), &ifs))
                            .collect::<String>()
                    ),
                    format!("{before}{}{after}", one("f", &quiet)),
                )
            };
        let braces = "if(x==1){g(\"TEXT\");}\n";
        vec![
            case(
                "a.go",
                "package p\n",
                "func NAME(x int) {\nBODY}\n",
                "if x==1 {g(\"TEXT\")}\n",
                "//",
                "",
            ),
            case(
                "a.rs",
                "",
                "fn NAME(x: u8) {\nBODY}\n",
                "if x==1 {g(\"TEXT\");}\n",
                "//",
                "",
            ),
            case(
                "a.py",
                "",
                "def NAME(x):\nBODY\n",
                "  if(x==1): g(\"TEXT\")\n",
                "  #",
                "",
            ),
            case(
                "a.ts",
                "",
                "function NAME(x: number) {\nBODY}\n",
                braces,
                "//",
                "",
            ),
            case(
                "a.tsx",
                "",
                "function NAME(x: number) {\nBODY}\n",
                braces,
                "//",
                "",
            ),
            case("a.js", "", "function NAME(x) {\nBODY}\n", braces, "//", ""),
            case("a.jsx", "", "function NAME(x) {\nBODY}\n", braces, "//", ""),
            case(
                "A.java",
                "class A {\n",
                "void NAME(int x) {\nBODY}\n",
                braces,
                "//",
                "}\n",
            ),
            case("a.c", "", "void NAME(int x) {\nBODY}\n", braces, "//", ""),
            case("a.cpp", "", "void NAME(int x) {\nBODY}\n", braces, "//", ""),
            case(
                "A.cs",
                "class A {\n",
                "void NAME(int x) {\nBODY}\n",
                braces,
                "//",
                "}\n",
            ),
            case(
                "a.rb",
                "",
                "def NAME(x)\nBODYend\n",
                "if(x==1) then g(\"TEXT\") end\n",
                "#",
                "",
            ),
            case(
                "a.php",
                "<?php\n",
                "function NAME($x) {\nBODY}\n",
                "if($x==1){g(\"TEXT\");}\n",
                "//",
                "",
            ),
            case(
                "a.sh",
                "",
                "NAME() {\nBODY}\n",
                "if g; then g \"TEXT\"; fi\n",
                "#",
                "",
            ),
        ]
    }

    #[test]
    fn test_structural_complexity_is_the_largest_cyclomatic_of_a_function() {
        for (file, one, many, quiet) in structural_cases() {
            let score = |source: &str| Analyzer::new().analyze_source(source, file).unwrap();
            // Cyclomatic complexity 41 is 11 above the threshold.
            let one = score(&one);
            assert_eq!(one.structural_complexity, 14.5, "{file}");
            assert_eq!(
                one.penalties_applied[0].issue, "High cyclomatic complexity: 41",
                "{file}"
            );
            assert_eq!(score(&many).structural_complexity, 20.0, "{file}");
            assert_eq!(
                score(&quiet).structural_complexity,
                20.0,
                "{file}: the text of a comment and of a string is not a branch"
            );
        }
    }

    #[test]
    fn test_a_script_without_a_function_has_a_structural_complexity() {
        let source = "if x == 1:\n    g()\n".repeat(40);
        let score = Analyzer::new().analyze_source(&source, "a.py").unwrap();
        assert_eq!(score.structural_complexity, 14.5);
    }

    #[test]
    fn test_nesting_depth() {
        // Each source has a loop that holds an `if`, inside the classes,
        // modules, and functions of the language. Only the loop and the
        // `if` are nesting.
        let cases: &[(&str, &str)] = &[
            (
                "a.rs",
                "mod m { impl S { fn f(&self) { for x in y { if x { g(); } } } } }",
            ),
            (
                "a.go",
                "package p\nfunc f() { for { if x { g() } } }\n",
            ),
            (
                "a.py",
                "class C:\n    def f(self):\n        for x in y:\n            if x:\n                g()\n",
            ),
            (
                "script.py",
                "for x in y:\n    if x:\n        g()\n",
            ),
            (
                "a.js",
                "class C { f() { for (const x of y) { if (x) { g(); } } } }",
            ),
            (
                "a.ts",
                "class C { f(y: number[]): void { for (const x of y) { if (x) { g(); } } } }",
            ),
            (
                "a.tsx",
                "function F() { for (const x of y) { if (x) { g(); } } return <div>{x}</div>; }",
            ),
            (
                "A.java",
                "class C { void f() { for (;;) { if (x) { g(); } } } }",
            ),
            (
                "a.c",
                "void f(void) { for (;;) { if (x) { g(); } } }",
            ),
            (
                "a.cpp",
                "namespace n { class C { void f() { for (;;) { if (x) { g(); } } } }; }",
            ),
            (
                "A.cs",
                "namespace N { class C { void F() { foreach (var x in y) { if (x) { G(); } } } } }",
            ),
            (
                "a.rb",
                "module M\n  class C\n    def f\n      while x\n        if y\n          g\n        end\n      end\n    end\n  end\nend\n",
            ),
            (
                "a.php",
                "<?php class C { function f() { foreach ($y as $x) { if ($x) { g(); } } } }",
            ),
            (
                "a.sh",
                "f() {\n  for x in a; do\n    if [ -n \"$x\" ]; then\n      g\n    fi\n  done\n}\n",
            ),
        ];
        for (path, source) in cases {
            let parsed = parse_source(source, path).unwrap();
            assert_eq!(
                complexity::structure_of_file(&parsed).max_nesting,
                2,
                "{path}"
            );
        }
    }

    #[test]
    fn test_nesting_in_a_method_ignores_the_class_braces() {
        let source = "class C {\n  void f() {\n    for (;;) {\n      if (a) {\n        if (b) {\n          if (c) {\n            g();\n          }\n        }\n      }\n    }\n  }\n}\n";
        let score = Analyzer::new().analyze_source(source, "C.java").unwrap();
        assert!(
            score
                .penalties_applied
                .iter()
                .all(|penalty| penalty.source_metric != "semantic_complexity"),
            "{:?}",
            score.penalties_applied
        );
    }

    #[test]
    fn test_duplication_detection() {
        let analyzer = Analyzer::new();
        // Lines must be exactly identical to count as duplicates
        let source = r#"
calculate_something_long();
calculate_something_long();
calculate_something_long();
calculate_something_long();
"#;
        let ratio = analyzer.estimate_duplication_ratio(source);
        // 4 identical lines, 3 are duplicates: 3/4 = 0.75
        assert!(ratio > 0.0, "ratio should be > 0.0, got {}", ratio);
    }

    #[test]
    fn test_coupling_counts_the_different_modules_of_each_language() {
        // The file, the text before and after the imports, one import, and a
        // comment and a string that have the text of an import.
        let cases = [
            (
                "a.go",
                "package p\nimport (\n",
                "\"a/mN\"\n",
                ")\n// import \"a/mN\"\n",
            ),
            ("a.rs", "", "use a::mN;\n", "// use a::mN;\n"),
            ("a.py", "", "import mN\n", "\"\"\"\nimport mN\n\"\"\"\n"),
            ("b.py", "", "from mN import a, b\n", "# from mN import a\n"),
            (
                "a.ts",
                "",
                "import { a, b } from \"./mN\";\n",
                "/*\nimport a from \"mN\";\n*/\n",
            ),
            (
                "a.tsx",
                "",
                "import { a, b } from \"./mN\";\n",
                "/*\nimport a from \"mN\";\n*/\n",
            ),
            (
                "a.js",
                "",
                "import { a, b } from \"./mN\";\n",
                "const t = `\nimport a from \"mN\";\n`;\n",
            ),
            (
                "a.jsx",
                "",
                "import a from \"./mN\";\n",
                "// import a from \"mN\";\n",
            ),
            (
                "b.js",
                "",
                "const aN = require(\"./mN\");\n",
                "// require(\"mN\");\n",
            ),
            ("A.java", "", "import a.b.CN;\n", "// import a.b.DN;\n"),
            (
                "a.c",
                "",
                "#include \"mN.h\"\n",
                "/*\n#include \"oN.h\"\n*/\n",
            ),
            ("a.cpp", "", "#include <mN>\n", "// #include <oN>\n"),
            ("A.cs", "", "using A.MN;\n", "// using B.MN;\n"),
            ("a.rb", "", "require \"mN\"\n", "# require \"oN\"\n"),
            ("a.php", "<?php\n", "use A\\MN;\n", "// use B\\MN;\n"),
            (
                "b.php",
                "<?php\n",
                "require \"mN.php\";\n",
                "// require \"oN.php\";\n",
            ),
            ("a.sh", "", "source ./mN.sh\n", "# source ./oN.sh\n"),
        ];
        for (file, before, import, after) in cases {
            let source = |import: &str, count: usize, repeat: usize| {
                let lines = |text: &str, count: usize| {
                    (0..count)
                        .map(|n| text.replace('N', &n.to_string()))
                        .collect::<String>()
                };
                let imports = lines(import, count).repeat(repeat);
                // `after` closes the import block of Go.
                let comments = match after.strip_prefix(")\n") {
                    Some(comment) => format!(")\n{}", lines(comment, 30)),
                    None => lines(after, 30),
                };
                format!("{before}{imports}{comments}")
            };
            let score = |source: String| {
                Analyzer::new()
                    .analyze_source(&source, file)
                    .unwrap()
                    .coupling_score
            };
            // Each module above 20 costs 0.2 points.
            assert_eq!(score(source(import, 30, 1)), 13.0, "{file}");
            assert_eq!(score(source(import, 15, 3)), 15.0, "{file}: repeated");
        }
    }

    #[test]
    fn test_the_declaration_of_a_rust_module_file_is_not_an_import() {
        let source: String = (0..30).map(|n| format!("mod m{n};\n")).collect();
        let score = Analyzer::new().analyze_source(&source, "lib.rs").unwrap();
        assert_eq!(score.coupling_score, 15.0);
    }

    #[test]
    fn test_documentation_is_the_part_of_the_lines_with_a_comment() {
        // Each source has 10 lines, and 4 of them have a comment.
        let block = "/* one\n * two\n */\n";
        let slash = |code: &str| format!("{block}{code}x // four\n\n\n\n\n\n");
        let cases: Vec<(&str, String)> = vec![
            ("a.go", format!("{block}package p\nvar x = \"// no\" // four\n\n\n\n\n\n")),
            ("a.rs", "//! one\n/// two\n// three\nconst X: &str = \"// no\"; /* four */\n\n\n\n\n\n\n".into()),
            ("a.py", "\"\"\"One.\n\ntwo\n\"\"\"\nx = \"\"\"\n# no\n\"\"\"\n\n\n\n".into()),
            ("b.py", "#!/usr/bin/env python\ndef f():\n    # one\n    \"\"\"two\n    three\"\"\"\n    return \"# no\"\n# four\n\n\n\n".into()),
            ("a.ts", slash("const t = '// no';\n").replace("x //", "g(); //")),
            ("a.tsx", slash("const t = '// no';\n").replace("x //", "g(); //")),
            ("a.js", slash("const t = '// no';\n").replace("x //", "g(); //")),
            ("a.jsx", slash("const t = '// no';\n").replace("x //", "g(); //")),
            ("A.java", slash("").replace("x //", "class A {} //") + "\n"),
            ("a.c", slash("char *t = \"// no\";\n").replace("x //", "int y; //")),
            ("a.cpp", slash("auto t = \"// no\";\n").replace("x //", "int y; //")),
            ("A.cs", slash("").replace("x //", "class A {} //") + "\n"),
            ("a.rb", "#!/usr/bin/env ruby\n# one\n# two\nx = \"# no\" # three\n# four\n\n\n\n\n\n".into()),
            ("a.php", format!("<?php\n{block}# four\n$x = \"# no\";\n\n\n\n\n")),
            ("a.sh", "#!/bin/bash\n# one\n# two\nx=\"# no\" # three\n# four\n\n\n\n\n\n".into()),
        ];
        for (file, source) in cases {
            assert_eq!(source.lines().count(), 10, "{file}: {source}");
            let parsed = parse_source(&source, file).unwrap();
            assert_eq!(comment_line_count(&parsed), 4, "{file}");
            let score = Analyzer::new().analyze_source(&source, file).unwrap();
            assert_eq!(score.doc_coverage, 2.0, "{file}");
        }
    }

    #[test]
    fn test_consistency_analysis() {
        let analyzer = Analyzer::new();
        let source = "    line1\n    line2\n    line3\n";
        let score = analyzer.analyze_consistency(source);
        assert!(score > 0.0);
    }

    #[test]
    fn test_files_are_in_the_order_of_the_score_with_the_lowest_first() {
        let score = |file: &str, total: f32| Score {
            file: file.to_string(),
            total,
            ..Score::default()
        };
        let analysis = aggregate_project_score(vec![
            score("a.rs", 90.0),
            score("c.rs", 40.0),
            score("b.rs", 40.0),
            score("d.rs", 75.5),
        ]);
        let order: Vec<&str> = analysis
            .files
            .iter()
            .map(|file| file.file.as_str())
            .collect();
        assert_eq!(order, ["b.rs", "c.rs", "d.rs", "a.rs"]);
        let json = serde_json::to_value(&analysis.files[2]).unwrap();
        assert_eq!(json["total"].to_string(), "75.5");
        let weights = serde_json::to_value(Weights::default()).unwrap();
        for (name, weight) in weights.as_object().unwrap() {
            assert!(weight.to_string().len() <= 5, "{name}: {weight}");
        }
    }

    #[test]
    fn test_aggregate_project_score() {
        let scores = vec![
            Score {
                total: 90.0,
                grade: Grade::AMinus,
                language: FileLanguage::Rust,
                ..Score::new()
            },
            Score {
                total: 80.0,
                grade: Grade::BMinus,
                language: FileLanguage::Rust,
                ..Score::new()
            },
        ];
        let analysis = aggregate_project_score(scores);
        assert_eq!(analysis.total_files, 2);
        assert_eq!(analysis.average_score, 85.0);
    }

    #[test]
    fn test_critical_defects_detection() {
        // Rust code with .unwrap() should be flagged
        let (count, has_critical) =
            detect_critical_defects("let x = foo.unwrap();", Language::Rust);
        assert_eq!(count, 1);
        assert!(
            has_critical,
            "has_critical should be true when defects found"
        );

        // Clean code should not be flagged
        let (count, has_critical) =
            detect_critical_defects("let x = foo.unwrap_or_default();", Language::Rust);
        assert_eq!(count, 0);
        assert!(
            !has_critical,
            "has_critical should be false when no defects"
        );
    }

    #[test]
    fn test_critical_defects_skips_test_modules() {
        let source = r#"
fn production() {
    let x = safe_call();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_something() {
        let x = some_option.unwrap();
        assert!(x > 0);
    }
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 0, "unwrap() in #[cfg(test)] should not count");
        assert!(!has_critical);
    }

    #[test]
    fn test_critical_defects_counts_production_unwrap_with_test_module() {
        let source = r#"
fn production() {
    let x = some_option.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_something() {
        let x = other.unwrap();
    }
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 1, "only production unwrap() should count");
        assert!(has_critical);
    }

    #[test]
    fn test_critical_defects_skips_test_with_unbalanced_braces_in_strings() {
        // Extra closing braces in string literals fool brace-counting into
        // thinking the test module ended early, causing a false positive
        // on the unwrap() that is still inside test code.
        let source = r#"
fn production() {
    let x = safe_call();
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOSE: &str = "}}}}";

    #[test]
    fn test_brace_edge() {
        let result = parse("}}").unwrap();
    }
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(
            count, 0,
            "unwrap() inside #[cfg(test)] should not count even with unbalanced braces in strings"
        );
        assert!(!has_critical);
    }

    #[test]
    fn test_critical_defects_handles_crlf_line_endings() {
        // Many CRLF lines before the test module to accumulate byte drift.
        // Each \r\n adds 1 byte of drift when tracked as +1 instead of +2.
        // After enough lines, production code right after the module close
        // may be incorrectly suppressed if drift pushes its offset into
        // the test module's byte range.
        let mut source = String::new();
        for i in 0..50 {
            source.push_str(&format!("fn f{}() {{}}\r\n", i));
        }
        source.push_str("#[cfg(test)]\r\nmod tests {\r\n    fn t() { let x = v.unwrap(); }\r\n}\r\nfn after() { let b = w.unwrap(); }\r\n");
        let (count, has_critical) = detect_critical_defects(&source, Language::Rust);
        assert_eq!(
            count, 1,
            "only the production unwrap() after the test module should count with CRLF"
        );
        assert!(has_critical);
    }

    #[test]
    fn test_critical_defects_ignores_cfg_not_test() {
        let source = r#"
#[cfg(not(test))]
mod production_only {
    fn risky() {
        let x = val.unwrap();
    }
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(
            count, 1,
            "#[cfg(not(test))] is production code, unwrap() should count"
        );
        assert!(has_critical);
    }

    #[test]
    fn test_critical_defects_skips_nested_cfg_test() {
        let source = r#"
mod inner {
    fn production() {
        let x = safe_call();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn test_nested() {
            let x = val.unwrap();
        }
    }
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(
            count, 0,
            "unwrap() inside nested #[cfg(test)] should not count"
        );
        assert!(!has_critical);
    }

    #[test]
    fn test_critical_defects_auto_fail() {
        let analyzer = Analyzer::new();
        // Source with .unwrap() should trigger critical defect
        let source = r#"
fn risky() {
    let x = some_option.unwrap();
}
"#;
        let result = analyzer.analyze_source(source, "test.rs").unwrap();
        assert!(result.critical_defects_count > 0);
        assert!(result.has_critical_defects);
        assert_eq!(result.total, 0.0);
        assert_eq!(result.grade, Grade::F);
    }

    #[test]
    fn test_precomputed_hotspot_and_temporal_used() {
        use crate::analyzers::hotspot as hs;
        use crate::analyzers::temporal as tp;
        use crate::core::{AnalysisContext, FileSet};

        let tmp = tempfile::TempDir::new().unwrap();
        let file_path = tmp.path().join("lib.rs");
        std::fs::write(&file_path, "fn hello() {}\n").unwrap();

        let hotspot_analysis = hs::Analysis {
            hotspots: vec![hs::Hotspot {
                file: "lib.rs".to_string(),
                score: 0.8,
                severity: hs::Severity::High,
                churn_percentile: 90.0,
                complexity_percentile: 85.0,
                commits: 42,
                avg_complexity: 12.0,
                churn_score: 42.0,
                total_complexity: 120,
            }],
            summary: hs::AnalysisSummary {
                total_hotspots: 1,
                critical_count: 0,
                high_count: 1,
            },
            churn_window: None,
        };

        let temporal_analysis = tp::Analysis {
            generated_at: "2025-01-01T00:00:00Z".to_string(),
            period_days: Some(30),
            churn_window: None,
            min_cochanges: 3,
            couplings: vec![tp::FileCoupling {
                file_a: "lib.rs".to_string(),
                file_b: "other.rs".to_string(),
                cochange_count: 5,
                coupling_strength: 0.7,
                commits_a: 10,
                commits_b: 7,
                dependency: None,
                is_hidden: false,
            }],
            not_shown: None,
            summary: tp::Summary {
                total_couplings: 1,
                strong_couplings: 1,
                avg_coupling_strength: 0.7,
                max_coupling_strength: 0.7,
                total_files_analyzed: 2,
                hidden_couplings: None,
                unknown_dependencies: None,
            },
        };

        let analyzer = Analyzer::new()
            .with_precomputed_hotspot(hotspot_analysis)
            .with_precomputed_temporal(temporal_analysis);

        let file_set = FileSet::from_files(tmp.path().to_path_buf(), vec![file_path]);
        let config = crate::config::Config::default();
        let ctx = AnalysisContext::new(&file_set, &config, None);

        let result = AnalyzerTrait::analyze(&analyzer, &ctx).unwrap();
        assert_eq!(result.total_files, 1);

        let score = &result.files[0];
        assert_eq!(score.file, "lib.rs");

        // Hotspot was 0.8 risk => hotspot_score = weight * (1 - 0.8) = 10 * 0.2 = 2.0
        assert!(
            (score.hotspot_score - 2.0).abs() < 0.01,
            "expected hotspot_score ~2.0 from precomputed data, got {}",
            score.hotspot_score
        );

        // Temporal: lib.rs appears in 1 coupling, max coupling count is 1,
        // so normalized = 1.0 => temporal_coupling_score = 10 * (1 - 1.0) = 0.0
        assert!(
            score.temporal_coupling_score.abs() < 0.01,
            "expected temporal_coupling_score ~0.0 from precomputed data, got {}",
            score.temporal_coupling_score
        );
    }

    #[test]
    fn test_precomputed_none_is_backward_compatible() {
        use crate::core::{AnalysisContext, FileSet};

        let tmp = tempfile::TempDir::new().unwrap();
        let file_path = tmp.path().join("lib.rs");
        std::fs::write(&file_path, "fn hello() {}\n").unwrap();

        let analyzer = Analyzer::new();
        let file_set = FileSet::from_files(tmp.path().to_path_buf(), vec![file_path]);
        let config = crate::config::Config::default();
        let ctx = AnalysisContext::new(&file_set, &config, None);

        let result = AnalyzerTrait::analyze(&analyzer, &ctx).unwrap();
        assert_eq!(result.total_files, 1);

        let score = &result.files[0];
        // No precomputed data and no git repo => full points (default)
        assert!(
            (score.hotspot_score - 10.0).abs() < 0.01,
            "expected full hotspot points without precomputed data, got {}",
            score.hotspot_score
        );
        assert!(
            (score.temporal_coupling_score - 10.0).abs() < 0.01,
            "expected full temporal points without precomputed data, got {}",
            score.temporal_coupling_score
        );
    }

    #[test]
    fn test_unwrap_in_string_literal_not_flagged() {
        let source = r#"
fn mutate() -> Vec<&'static str> {
    vec![
        "Replace .unwrap_or(...) with .unwrap()",
        "Replace .unwrap_or_else(...) with .unwrap()",
        ".unwrap()",
    ]
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(
            count, 0,
            ".unwrap() inside string literals should not count as critical defects"
        );
        assert!(!has_critical);
    }

    #[test]
    fn test_unwrap_in_raw_string_not_flagged() {
        let source = "fn doc() -> &'static str {\n    r#\"call .unwrap() to get the value\"#\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(
            count, 0,
            ".unwrap() inside raw string literals should not count"
        );
        assert!(!has_critical);
    }

    #[test]
    fn test_panic_in_string_literal_not_flagged() {
        let source = r#"
fn describe() -> &'static str {
    "this will panic! if misused"
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 0, "panic! inside string literals should not count");
        assert!(!has_critical);
    }

    #[test]
    fn test_real_unwrap_still_detected() {
        let source = r#"
fn risky() {
    let x = some_option.unwrap();
    let y = other.unwrap();
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 2, "both real .unwrap() calls should be detected");
        assert!(has_critical);
    }

    #[test]
    fn test_real_panic_still_detected() {
        let source = r#"
fn risky() {
    panic!("something went wrong");
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 1);
        assert!(has_critical);
    }

    #[test]
    fn test_unwrap_in_comment_not_flagged() {
        let source = r#"
// Don't use .unwrap() in production
/// Example: foo.unwrap()
fn safe() -> i32 { 42 }
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 0, ".unwrap() in comments should not count");
        assert!(!has_critical);
    }

    #[test]
    fn test_go_panic_in_string_not_flagged() {
        let source = r#"
package main

func describe() string {
    return "will panic( if bad input"
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Go);
        assert_eq!(count, 0, "panic( inside Go string should not count");
        assert!(!has_critical);
    }

    #[test]
    fn test_go_real_panic_detected() {
        let source = r#"
package main

func risky() {
    panic("fatal error")
}
"#;
        let (count, has_critical) = detect_critical_defects(source, Language::Go);
        assert_eq!(count, 1);
        assert!(has_critical);
    }

    // -----------------------------------------------------------------------
    // Python critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_python_eval_detected() {
        let source = "result = eval(user_input)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 1, "eval() should be detected as critical defect");
        assert!(has_critical);
    }

    #[test]
    fn test_python_exec_detected() {
        let source = "exec(code_string)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 1, "exec() should be detected as critical defect");
        assert!(has_critical);
    }

    #[test]
    fn test_python_eval_in_string_not_flagged() {
        let source = "msg = \"do not use eval() in production\"\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 0, "eval() in string should not be flagged");
        assert!(!has_critical);
    }

    #[test]
    fn test_python_eval_in_comment_not_flagged() {
        let source = "# eval() is dangerous\nx = 42\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 0, "eval() in comment should not be flagged");
        assert!(!has_critical);
    }

    #[test]
    fn test_python_multiple_defects() {
        let source = "a = eval(x)\nb = exec(y)\nc = eval(z)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 3);
        assert!(has_critical);
    }

    // -----------------------------------------------------------------------
    // JavaScript/TypeScript critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_js_eval_detected() {
        let source = "const result = eval(userInput);\n";
        let (count, has_critical) = detect_critical_defects(source, Language::JavaScript);
        assert_eq!(count, 1, "eval() should be detected in JavaScript");
        assert!(has_critical);
    }

    #[test]
    fn test_ts_eval_detected() {
        let source = "const result: any = eval(userInput);\n";
        let (count, has_critical) = detect_critical_defects(source, Language::TypeScript);
        assert_eq!(count, 1, "eval() should be detected in TypeScript");
        assert!(has_critical);
    }

    #[test]
    fn test_js_eval_in_string_not_flagged() {
        let source = "const msg = \"never use eval() here\";\n";
        let (count, has_critical) = detect_critical_defects(source, Language::JavaScript);
        assert_eq!(count, 0, "eval() in string should not be flagged");
        assert!(!has_critical);
    }

    // -----------------------------------------------------------------------
    // Ruby critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_ruby_eval_detected() {
        let source = "result = eval(user_input)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Ruby);
        assert_eq!(count, 1, "eval() should be detected in Ruby");
        assert!(has_critical);
    }

    #[test]
    fn test_ruby_system_detected() {
        let source = "system(user_command)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Ruby);
        assert_eq!(count, 1, "system() should be detected in Ruby");
        assert!(has_critical);
    }

    #[test]
    fn test_ruby_eval_in_string_not_flagged() {
        let source = "msg = \"eval() is dangerous\"\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Ruby);
        assert_eq!(count, 0, "eval() in string should not be flagged");
        assert!(!has_critical);
    }

    // -----------------------------------------------------------------------
    // Java critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_java_system_exit_detected() {
        let source =
            "public class Main {\n    void shutdown() {\n        System.exit(1);\n    }\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Java);
        assert_eq!(count, 1, "System.exit() should be detected in Java");
        assert!(has_critical);
    }

    #[test]
    fn test_java_system_exit_in_string_not_flagged() {
        let source = "public class Main {\n    String msg = \"System.exit(1) is bad\";\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Java);
        assert_eq!(count, 0, "System.exit() in string should not be flagged");
        assert!(!has_critical);
    }

    // -----------------------------------------------------------------------
    // C/C++ critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_c_gets_detected() {
        let source = "#include <stdio.h>\nint main() {\n    char buf[64];\n    gets(buf);\n    return 0;\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::C);
        assert_eq!(count, 1, "gets() should be detected in C");
        assert!(has_critical);
    }

    #[test]
    fn test_c_system_detected() {
        let source = "#include <stdlib.h>\nint main(int argc, char **argv) {\n    system(argv[1]);\n    return 0;\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::C);
        assert_eq!(count, 1, "system() should be detected in C");
        assert!(has_critical);
    }

    #[test]
    fn test_cpp_gets_detected() {
        let source = "#include <cstdio>\nint main() {\n    char buf[64];\n    gets(buf);\n    return 0;\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Cpp);
        assert_eq!(count, 1, "gets() should be detected in C++");
        assert!(has_critical);
    }

    #[test]
    fn test_c_gets_in_string_not_flagged() {
        let source = "#include <stdio.h>\nint main() {\n    printf(\"gets(buf) is unsafe\");\n    return 0;\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::C);
        assert_eq!(count, 0, "gets() in string should not be flagged");
        assert!(!has_critical);
    }

    // -----------------------------------------------------------------------
    // C# critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_csharp_process_start_detected() {
        let source = "using System.Diagnostics;\nclass Main {\n    void Run() {\n        Process.Start(cmd);\n    }\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::CSharp);
        assert_eq!(count, 1, "Process.Start() should be detected in C#");
        assert!(has_critical);
    }

    #[test]
    fn test_csharp_process_start_in_string_not_flagged() {
        let source = "class Main {\n    string msg = \"Process.Start() is risky\";\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::CSharp);
        assert_eq!(count, 0, "Process.Start() in string should not be flagged");
        assert!(!has_critical);
    }

    // -----------------------------------------------------------------------
    // PHP critical defect detection
    // -----------------------------------------------------------------------

    #[test]
    fn test_php_eval_detected() {
        let source = "<?php\neval($user_input);\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Php);
        assert_eq!(count, 1, "eval() should be detected in PHP");
        assert!(has_critical);
    }

    #[test]
    fn test_php_shell_exec_detected() {
        let source = "<?php\nshell_exec($cmd);\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Php);
        assert_eq!(count, 1, "shell_exec() should be detected in PHP");
        assert!(has_critical);
    }

    #[test]
    fn test_php_system_detected() {
        let source = "<?php\nsystem($cmd);\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Php);
        assert_eq!(count, 1, "system() should be detected in PHP");
        assert!(has_critical);
    }

    // -----------------------------------------------------------------------
    // Security categories come from the sink table
    // -----------------------------------------------------------------------

    #[test]
    fn test_unsafe_deserialization_is_a_critical_defect() {
        let source = "import pickle\n\ndef run(blob):\n    return pickle.loads(blob)\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 1);
        assert!(has_critical);
    }

    #[test]
    fn test_command_through_an_alias_is_a_critical_defect() {
        let source = "import os as shell\n\ndef run(command):\n    shell.system(command)\n";
        let (count, _) = detect_critical_defects(source, Language::Python);
        assert_eq!(count, 1);
    }

    #[test]
    fn test_a_command_with_literal_arguments_is_not_a_critical_defect() {
        let source = "#include <stdlib.h>\nint main() {\n    system(\"ls\");\n    return 0;\n}\n";
        let (count, has_critical) = detect_critical_defects(source, Language::C);
        assert_eq!(count, 0);
        assert!(!has_critical);
    }

    #[test]
    fn test_a_safe_variant_and_a_weak_hash_are_not_critical_defects() {
        let source = "import hashlib\nimport subprocess\n\ndef run(data):\n    subprocess.run([\"ls\"])\n    return hashlib.md5(data)\n";
        let (count, _) = detect_critical_defects(source, Language::Python);
        assert_eq!(
            count, 0,
            "a weak hash is a finding of `security`, not a defect"
        );
    }

    #[test]
    fn test_a_sink_in_a_rust_test_module_is_not_a_critical_defect() {
        let source = "pub fn run(x: Option<u8>) -> u8 {\n    x.unwrap()\n}\n\n#[cfg(test)]\nmod tests {\n    fn t(c: &str) {\n        std::process::Command::new(c);\n    }\n}\n";
        let (count, _) = detect_critical_defects(source, Language::Rust);
        assert_eq!(count, 1, "only the production unwrap counts");
    }

    #[test]
    fn test_php_eval_in_string_not_flagged() {
        let source = "<?php\n$msg = \"eval() is dangerous\";\n";
        let (count, has_critical) = detect_critical_defects(source, Language::Php);
        assert_eq!(count, 0, "eval() in string should not be flagged");
        assert!(!has_critical);
    }
}
