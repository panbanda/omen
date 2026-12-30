//! Builds the change set of a branch.
//!
//! The functions build the shared index at the base and at the head. They
//! read each file from a git tree. Without `--worktree`, the working tree does
//! not matter. They compare the two indexes by symbol key.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::coverage;
use super::growth::{self, ComplexityMap};
use super::model::*;
use super::moves::{self, Move};
use crate::analyzers::{hotspot, satd, stubs};
use crate::config::Config;
use crate::core::{
    is_test_file, AnalysisContext, Analyzer as _, ContentSource, FileSet, Result, TreeSource,
};
use crate::core::{NotAnalyzed, Selection};
use crate::git::{GitRepo, Range};
use crate::index::build::CodeIndex;
use crate::index::extract::FileSymbols;
use crate::index::model::{ResolutionBasis, ResolutionStatus, Symbol, SymbolKind};
use crate::index::view::{CallView, DEFAULT_MIN_BASIS};
use crate::test_coverage::Coverage;

const SHORT_SHA: usize = 7;

/// The tree of one commit with its index.
pub(super) struct Side {
    pub(super) source: TreeSource,
    /// Each file of the tree, with the files that have no supported language.
    tree_files: BTreeSet<String>,
    file_set: FileSet,
    pub(super) index: Arc<CodeIndex>,
    edges: Edges,
    tests: Tests,
}

/// The calls between definitions that the index resolves, by the key of the
/// caller and the key of the callee.
#[derive(Default)]
struct Edges {
    calls: BTreeMap<(String, String), EdgeInfo>,
    callers_of: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Copy)]
struct EdgeInfo {
    /// The weakest basis of the call sites between the two definitions.
    basis: ResolutionBasis,
    /// The first line of a call site.
    line: u32,
}

impl Edges {
    fn add(&mut self, caller: &str, callee: &str, basis: ResolutionBasis, line: u32) {
        self.calls
            .entry((caller.to_string(), callee.to_string()))
            .and_modify(|info| {
                if basis.rank() < info.basis.rank() {
                    info.basis = basis;
                }
                info.line = info.line.min(line);
            })
            .or_insert(EdgeInfo { basis, line });
        self.callers_of
            .entry(callee.to_string())
            .or_default()
            .insert(caller.to_string());
    }

    fn from_view(view: &CallView) -> Self {
        let mut edges = Self::default();
        for call in view.call_resolutions() {
            if !matches!(
                call.status,
                ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
            ) {
                continue;
            }
            let Some(basis) = call.basis.filter(|b| b.rank() >= DEFAULT_MIN_BASIS.rank()) else {
                continue;
            };
            for callee in &call.candidates {
                edges.add(
                    &call.caller.qualified_name,
                    &callee.qualified_name,
                    basis,
                    call.line,
                );
            }
        }
        edges
    }

    fn direct_callers(&self, key: &str) -> impl Iterator<Item = &String> {
        self.callers_of.get(key).into_iter().flatten()
    }

    /// The number of definitions that reach `key` through calls.
    fn transitive_callers(&self, key: &str) -> usize {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::from([key]);
        while let Some(current) = queue.pop_front() {
            for caller in self.direct_callers(current) {
                if caller != key && seen.insert(caller) {
                    queue.push_back(caller);
                }
            }
        }
        seen.len()
    }

    fn weakest_basis(&self, key: &str) -> Option<ResolutionBasis> {
        self.direct_callers(key)
            .filter_map(|caller| self.calls.get(&(caller.clone(), key.to_string())))
            .map(|info| info.basis)
            .min_by_key(|basis| basis.rank())
    }
}

/// The tests of one side, by key.
#[derive(Default)]
struct Tests {
    /// The key is the key of the symbol. A test that is a call with a title
    /// has no symbol, and its key is the file, `#`, and the titles.
    by_key: BTreeMap<String, SideTest>,
}

struct SideTest {
    file: String,
    name: String,
    line: u32,
    disabled: Option<String>,
    body: Option<std::ops::Range<usize>>,
    /// The bytes of the call that registers a test without a symbol.
    call: Option<std::ops::Range<usize>>,
}

impl Tests {
    fn of(index: &CodeIndex) -> Self {
        let mut tests = Self::default();
        for file in &index.files {
            for case in &file.test_cases {
                let symbol = case.symbol.map(|position| &file.symbols[position]);
                let mut key = symbol.map_or_else(
                    || format!("{}#{}", file.file, case.name),
                    |symbol| symbol.key.to_string(),
                );
                if tests.by_key.contains_key(&key) {
                    key = format!("{key}~{}", case.range.start_line);
                }
                tests.by_key.insert(
                    key,
                    SideTest {
                        file: file.file.clone(),
                        name: case.name.clone(),
                        line: case.range.start_line,
                        disabled: case.disabled.as_ref().map(|disabled| disabled.form.clone()),
                        body: case.body.clone(),
                        call: symbol
                            .is_none()
                            .then_some(case.range.start_byte..case.range.end_byte),
                    },
                );
            }
        }
        tests
    }

    /// Adds the calls of the tests that have no symbol. The index gives such
    /// a call to no definition, or to the definition around the test.
    fn add_calls(&self, index: &CodeIndex, edges: &mut Edges) {
        let mut calls_of: BTreeMap<&str, Vec<(&std::ops::Range<usize>, &str)>> = BTreeMap::new();
        for (key, test) in &self.by_key {
            if let Some(call) = &test.call {
                calls_of.entry(&test.file).or_default().push((call, key));
            }
        }
        for tests in calls_of.values_mut() {
            tests.sort_by_key(|(range, _)| range.start);
        }
        for file in &index.files {
            let Some(tests) = calls_of.get(file.file.as_str()) else {
                continue;
            };
            for (reference, facts) in file.references.iter().zip(&file.reference_facts) {
                let start = reference.name_range.start_byte;
                let position = tests.partition_point(|(range, _)| range.start <= start);
                let Some((range, key)) = position.checked_sub(1).map(|position| tests[position])
                else {
                    continue;
                };
                // A definition in the test is the caller of its own calls.
                let in_definition = facts
                    .owner
                    .is_some_and(|owner| file.symbols[owner].range.start_byte >= range.start);
                let resolution = &reference.resolution;
                let is_edge = matches!(
                    resolution.status,
                    ResolutionStatus::Resolved | ResolutionStatus::UniqueCandidate
                );
                let basis = resolution
                    .basis
                    .filter(|basis| basis.rank() >= DEFAULT_MIN_BASIS.rank());
                let Some(basis) = basis.filter(|_| is_edge) else {
                    continue;
                };
                if start >= range.end || in_definition {
                    continue;
                }
                for callee in &resolution.candidates {
                    edges.add(key, callee, basis, reference.name_range.start_line);
                }
            }
        }
    }
}

/// The result of the comparison of the tests of two sides.
#[derive(Default)]
struct TestComparison {
    changes: Vec<TestChange>,
    added: usize,
    /// The key at the head for each key of the base that changed.
    alias: BTreeMap<String, String>,
}

/// A test of a changed file, with the text of its body.
struct ListedTest<'a> {
    key: &'a str,
    test: &'a SideTest,
    body: String,
}

/// The tests of the changed files, in the order of the file and the line.
fn listed_tests<'a>(side: &'a Side, changed_files: &BTreeSet<String>) -> Vec<ListedTest<'a>> {
    let mut contents: BTreeMap<&str, Option<Vec<u8>>> = BTreeMap::new();
    let mut tests: Vec<ListedTest<'a>> = side
        .tests
        .by_key
        .iter()
        .filter(|(_, test)| changed_files.contains(&test.file))
        .map(|(key, test)| {
            let content = contents
                .entry(&test.file)
                .or_insert_with(|| side.content(&test.file));
            let body = content
                .as_deref()
                .zip(test.body.clone())
                .and_then(|(content, body)| content.get(body))
                .map(|body| String::from_utf8_lossy(body).into_owned())
                .unwrap_or_default();
            ListedTest { key, test, body }
        })
        .collect();
    tests.sort_by_key(|listed| (&listed.test.file, listed.test.line, listed.key));
    tests
}

/// The evidence that two tests are the same test, the strongest first.
#[derive(Clone, Copy)]
enum SameTest {
    FileNameAndBody,
    FileAndName,
    NameAndBody,
    Body,
}

impl SameTest {
    const RANKED: [Self; 4] = [
        Self::FileNameAndBody,
        Self::FileAndName,
        Self::NameAndBody,
        Self::Body,
    ];

    /// Two tests with an equal key are the same test. `file` is the path at the head.
    fn key<'a>(self, listed: &'a ListedTest<'_>, file: &str) -> Option<(String, &'a str)> {
        let id = format!("{file}#{}", listed.test.name);
        let leaf = || {
            let name = strip_ordinal(&id).rsplit(['#', '.', '>']).next();
            name.unwrap_or("").trim().to_string()
        };
        let body = listed.body.as_str();
        // An empty body is not evidence without a name.
        let has_code = body.contains(char::is_alphanumeric);
        match self {
            Self::FileNameAndBody => Some((strip_ordinal(&id).to_string(), body)),
            Self::FileAndName => Some((strip_ordinal(&id).to_string(), "")),
            Self::NameAndBody => Some((leaf(), body)),
            Self::Body => has_code.then(|| (String::new(), body)),
        }
    }
}

/// Compares the tests of the changed files. A test that has a new name or is
/// in a different file, but has the same body, is not removed.
fn compare_tests(
    base: &Side,
    head: &Side,
    changed_files: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
) -> TestComparison {
    let old = listed_tests(base, changed_files);
    let new = listed_tests(head, changed_files);
    let mut pair_of: Vec<Option<usize>> = vec![None; old.len()];
    let mut taken = vec![false; new.len()];
    for evidence in SameTest::RANKED {
        let mut free: BTreeMap<_, VecDeque<usize>> = BTreeMap::new();
        for (position, listed) in new.iter().enumerate().filter(|(at, _)| !taken[*at]) {
            if let Some(key) = evidence.key(listed, &listed.test.file) {
                free.entry(key).or_default().push_back(position);
            }
        }
        for (position, listed) in old.iter().enumerate() {
            if pair_of[position].is_some() {
                continue;
            }
            let file = renames.get(&listed.test.file).unwrap_or(&listed.test.file);
            let found = evidence
                .key(listed, file)
                .and_then(|key| free.get_mut(&key)?.pop_front());
            if let Some(found) = found {
                pair_of[position] = Some(found);
                taken[found] = true;
            }
        }
    }
    let mut result = TestComparison {
        added: taken.iter().filter(|taken| !**taken).count(),
        ..TestComparison::default()
    };
    for (listed, pair) in old.iter().zip(&pair_of) {
        let Some(at_head) = pair.map(|position| &new[position]) else {
            result.changes.push(TestChange {
                name: listed.test.name.clone(),
                file: listed.test.file.clone(),
                line: listed.test.line,
                change: TestChangeKind::Removed,
                form: None,
            });
            continue;
        };
        if listed.key != at_head.key && listed.test.call.is_some() {
            result
                .alias
                .insert(listed.key.to_string(), at_head.key.to_string());
        }
        if listed.test.disabled.is_none() && at_head.test.disabled.is_some() {
            result.changes.push(TestChange {
                name: at_head.test.name.clone(),
                file: at_head.test.file.clone(),
                line: at_head.test.line,
                change: TestChangeKind::Disabled,
                form: at_head.test.disabled.clone(),
            });
        }
    }
    result.changes.sort_by(|left, right| {
        (&left.file, left.line, &left.name).cmp(&(&right.file, right.line, &right.name))
    });
    result
}

impl Side {
    fn load(directory: &Path, source: TreeSource, config: &Config) -> Result<Self> {
        let tree_files = source
            .list_files()?
            .iter()
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .collect();
        let file_set = FileSet::from_tree_source(&source, config)?;
        let index = {
            let context = AnalysisContext::new(&file_set, config, Some(directory))
                .with_content_source(Arc::new(source.clone()));
            context.code_index()?
        };
        let mut edges = Edges::from_view(&CallView::from_index(&index));
        let tests = Tests::of(&index);
        tests.add_calls(&index, &mut edges);
        Ok(Self {
            source,
            tree_files,
            file_set,
            index,
            edges,
            tests,
        })
    }

    pub(super) fn symbols(&self) -> BTreeMap<&str, (&FileSymbols, &Symbol)> {
        self.index
            .files
            .iter()
            .flat_map(|file| file.symbols.iter().map(move |symbol| (file, symbol)))
            .filter(|(_, symbol)| symbol.kind != SymbolKind::Field)
            .map(|(file, symbol)| (symbol.key.as_str(), (file, symbol)))
            .collect()
    }

    /// The files of `paths` that the file set has, as a file set that reads
    /// from this tree.
    pub(super) fn subset(&self, paths: &BTreeSet<String>) -> FileSet {
        let files = self
            .file_set
            .iter()
            .filter(|path| paths.contains(path.to_string_lossy().as_ref()))
            .cloned()
            .collect();
        FileSet::from_files(PathBuf::from("."), files)
    }

    pub(super) fn content(&self, file: &str) -> Option<Vec<u8>> {
        self.source.read(Path::new(file)).ok()
    }
}

pub(super) fn is_callable(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor | SymbolKind::Macro
    )
}

fn text_of<'a>(content: &'a [u8], symbol: &Symbol) -> &'a [u8] {
    content
        .get(symbol.range.start_byte..symbol.range.end_byte)
        .unwrap_or_default()
}

fn component_of(file: &str) -> String {
    match file.rsplit_once('/') {
        Some((directory, _)) => directory.to_string(),
        None => ".".to_string(),
    }
}

fn is_test_symbol(file: &str, symbol: Option<&Symbol>) -> bool {
    // The index gives the answer for a symbol. A caller without a symbol has only its path.
    symbol.map_or_else(|| is_test_file(Path::new(file)), Symbol::is_test)
}

/// Builds the change set of `HEAD` against the merge base of `HEAD` and
/// `target`. Without `target`, the function uses `main` or `master`.
///
/// The change set is for `directory`, which is a repository or a directory in
/// one. It has only the files of that directory, with paths relative to it. A
/// file that moves into the directory is added, and a file that moves out of
/// it is removed. A caller out of the directory is not in the change set.
pub fn compute(directory: &Path, target: Option<&str>, config: &Config) -> Result<ChangeSet> {
    compute_range(&Range::new(directory, target, false)?, config, None)
}

/// Builds the change set of a range. The head is `HEAD` or the working tree.
/// With a coverage report, each symbol has the lines that no test ran.
pub fn compute_range(
    range: &Range,
    config: &Config,
    coverage: Option<&Coverage>,
) -> Result<ChangeSet> {
    let directory = range.directory();
    let repo = GitRepo::open(directory)?;
    let file_changes = range.file_changes()?;

    let (base, head) = (
        Side::load(directory, range.base_source()?, config)?,
        Side::load(directory, range.head_source()?, config)?,
    );
    let renames = renames_of(range)?;
    let changed_files: BTreeSet<String> = file_changes
        .iter()
        .map(|change| change.path.to_string_lossy().replace('\\', "/"))
        .chain(renames.keys().cloned())
        .collect();
    let base_complexity = ComplexityMap::of(&base, &changed_files, config)?;
    let head_complexity = ComplexityMap::of(&head, &changed_files, config)?;

    let (mut symbols, mut alias) = compare_symbols(
        &base,
        &head,
        &changed_files,
        &renames,
        &base_complexity,
        &head_complexity,
    );
    let tests = compare_tests(&base, &head, &changed_files, &renames);
    alias.extend(tests.alias);
    let graph = build_graph(&base, &head, &symbols, &alias);
    let moves = moved_functions(&base, &head, &mut symbols, &renames);
    let mut notes = Vec::new();
    let mut new_findings = new_findings(&base, &head, &changed_files, &renames, &moves, config)?;
    new_findings.extend(growth::complex_functions(
        (&base, &base_complexity),
        (&head, &head_complexity),
        &symbols,
        &renames,
        &config.complexity,
        &mut notes,
    ));
    new_findings.sort_by(|left, right| {
        (&left.file, left.line, &left.detail).cmp(&(&right.file, right.line, &right.detail))
    });
    // The analyzer reads the working tree. It must have the content of the head.
    let hotspots = if !range.is_worktree() && has_uncommitted_changes(directory) {
        None
    } else {
        hotspots_of(directory)
    };
    let hotspots = hotspots.unwrap_or_else(|| {
        notes.push(
            "The hotspots were not read, because the working tree has uncommitted changes."
                .to_string(),
        );
        BTreeMap::new()
    });
    let files = file_entries(
        &repo,
        &file_changes,
        &base,
        &head,
        &renames,
        &symbols,
        &head_complexity,
        &hotspots,
    );
    let count_tests = |kind: TestChangeKind| {
        let matches = |test: &&TestChange| test.change == kind;
        tests.changes.iter().filter(matches).count()
    };
    let mut summary = Summary {
        tests_added: tests.added,
        tests_removed: count_tests(TestChangeKind::Removed),
        tests_disabled: count_tests(TestChangeKind::Disabled),
        ..summarize(&symbols, &files, &new_findings, &file_changes)
    };
    let changed = Selection::default().with_paths(changed_files.iter().map(PathBuf::from));
    let errors = head.index.files.iter().filter(|file| file.syntax_error);
    let changed_at_head = head.file_set.select(&changed);
    let not_analyzed = NotAnalyzed::of_index(
        &changed_at_head,
        errors
            .map(|file| &file.file)
            .filter(|file| changed_files.contains(*file)),
    )
    .with_over_size_limit(&head_complexity.over_size_limit);
    let coverage = coverage.map(|coverage| {
        let measured = coverage::measure(
            range,
            (&base, &head),
            &changed_at_head,
            &renames,
            coverage,
            &mut symbols,
        );
        if let Some((executable, uncovered)) = measured.totals {
            summary.executable_changed_lines = Some(executable);
            summary.uncovered_changed_lines = Some(uncovered);
        }
        notes.extend(measured.state.sentences());
        if !measured.edited.is_empty() {
            notes.push(format!(
                "The working tree and HEAD have a different content of {}. If the coverage report \
                 is for the working tree, add --worktree.",
                measured.edited.join(", ")
            ));
        }
        measured.state
    });

    Ok(ChangeSet {
        target: range.target.clone(),
        base: range.base.chars().take(SHORT_SHA).collect(),
        head: range.head.chars().take(SHORT_SHA).collect(),
        worktree: range.is_worktree(),
        summary,
        symbols,
        files,
        test_changes: tests.changes,
        notes,
        not_analyzed: (!not_analyzed.is_empty()).then_some(not_analyzed),
        new_findings,
        graph,
        security: None,
        coverage,
        files_read: changed_at_head.index_files().len(),
    })
}

/// The renames of git in a range, from the old path to the new path. The paths
/// are from the directory of the range, and the two files of a rename are in it.
pub(crate) fn renames_of(range: &Range) -> Result<BTreeMap<String, String>> {
    let output = range.git_diff(&["--name-status", "-z"])?;
    let text = String::from_utf8_lossy(&output);
    let mut tokens = text.split('\0').filter(|token| !token.is_empty());
    let mut renames = BTreeMap::new();
    while let Some(status) = tokens.next() {
        match status.chars().next() {
            Some('R') => {
                if let (Some(old), Some(new)) = (tokens.next(), tokens.next()) {
                    renames.insert(old.to_string(), new.to_string());
                }
            }
            Some('C') => {
                tokens.next();
                tokens.next();
            }
            _ => {
                tokens.next();
            }
        }
    }
    Ok(renames)
}

/// The key without the ordinal of a duplicate, for example `a.rs#plat~2`
/// gives `a.rs#plat`.
fn strip_ordinal(key: &str) -> &str {
    match key.rsplit_once('~') {
        Some((rest, digits))
            if rest.contains('#')
                && !digits.is_empty()
                && digits.chars().all(|c| c.is_ascii_digit()) =>
        {
            rest
        }
        _ => key,
    }
}

/// The key with the path that the head has for the file of the key.
pub(crate) fn renamed_key(key: &str, renames: &BTreeMap<String, String>) -> String {
    match key.split_once('#') {
        Some((file, name)) => format!("{}#{name}", renames.get(file).map_or(file, String::as_str)),
        None => key.to_string(),
    }
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    key: &'a str,
    file: &'a FileSymbols,
    symbol: &'a Symbol,
}

type Plan<'a> = Vec<(ChangeState, Option<Entry<'a>>, Option<Entry<'a>>)>;

/// Groups the symbols of the changed files by the key without the ordinal.
/// The group of the base uses the paths of the head. Each group is in
/// source order.
fn group_symbols<'a>(
    symbols: &BTreeMap<&'a str, (&'a FileSymbols, &'a Symbol)>,
    changed_files: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
) -> BTreeMap<String, Vec<Entry<'a>>> {
    let mut groups: BTreeMap<String, Vec<Entry<'a>>> = BTreeMap::new();
    for (key, (file, symbol)) in symbols {
        if !changed_files.contains(file.file.as_str()) {
            continue;
        }
        let group = strip_ordinal(&renamed_key(key, renames)).to_string();
        groups
            .entry(group)
            .or_default()
            .push(Entry { key, file, symbol });
    }
    for entries in groups.values_mut() {
        entries.sort_by_key(|entry| (entry.symbol.range.start_byte, entry.key));
    }
    groups
}

/// Pairs the definitions of one group. A definition that has the same
/// signature and the same text as one of the other side is paired first,
/// then one that has the same signature, and last, one that has the same
/// position among the rest. A key with an ordinal changes when a
/// definition is added before it, thus the ordinal is the last evidence.
fn pair_group<'a>(
    old: &[Entry<'a>],
    new: &[Entry<'a>],
    identical: &mut dyn FnMut(&Entry<'a>, &Entry<'a>) -> bool,
    plan: &mut Plan<'a>,
) {
    let mut old_used = vec![false; old.len()];
    let mut new_pair: Vec<Option<usize>> = vec![None; new.len()];
    for require_same_text in [true, false] {
        let mut matches = |left: &Entry<'a>, right: &Entry<'a>| {
            left.symbol.signature == right.symbol.signature
                && (!require_same_text || identical(left, right))
        };
        for (position, new_entry) in new.iter().enumerate() {
            if new_pair[position].is_some() {
                continue;
            }
            let found =
                (0..old.len()).find(|index| !old_used[*index] && matches(&old[*index], new_entry));
            if let Some(index) = found {
                old_used[index] = true;
                new_pair[position] = Some(index);
            }
        }
    }
    let mut rest = (0..old.len()).filter(|index| !old_used[*index]);
    for slot in new_pair.iter_mut().filter(|slot| slot.is_none()) {
        match rest.next() {
            Some(index) => *slot = Some(index),
            None => break,
        }
    }
    let paired: BTreeSet<usize> = new_pair.iter().flatten().copied().collect();
    for (position, new_entry) in new.iter().enumerate() {
        match new_pair[position] {
            Some(index) => {
                let old_entry = old[index];
                let same = old_entry.symbol.signature == new_entry.symbol.signature
                    && identical(&old_entry, new_entry);
                let state = if same {
                    ChangeState::Unchanged
                } else {
                    ChangeState::Changed
                };
                plan.push((state, Some(old_entry), Some(*new_entry)));
            }
            None => plan.push((ChangeState::Added, None, Some(*new_entry))),
        }
    }
    for (index, old_entry) in old.iter().enumerate() {
        if !paired.contains(&index) {
            plan.push((ChangeState::Removed, Some(*old_entry), None));
        }
    }
}

/// Compares the symbols of the changed files. The second result maps the
/// key of a base symbol to the key of the head symbol that replaces it, for
/// each pair whose keys differ.
fn compare_symbols(
    base: &Side,
    head: &Side,
    changed_files: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
    base_complexity: &ComplexityMap,
    head_complexity: &ComplexityMap,
) -> (Vec<SymbolChange>, BTreeMap<String, String>) {
    let before = base.symbols();
    let after = head.symbols();

    let mut contents: BTreeMap<(bool, String), Option<Vec<u8>>> = BTreeMap::new();
    let mut content = |is_head: bool, side: &Side, file: &str| {
        contents
            .entry((is_head, file.to_string()))
            .or_insert_with(|| side.content(file))
            .clone()
    };

    let mut identical = |old: &Entry<'_>, new: &Entry<'_>| {
        !is_callable(new.symbol.kind)
            || content(false, base, &old.file.file)
                .zip(content(true, head, &new.file.file))
                .is_some_and(|(old_content, new_content)| {
                    text_of(&old_content, old.symbol) == text_of(&new_content, new.symbol)
                })
    };

    let mut old_groups = group_symbols(&before, changed_files, renames);
    let mut new_groups = group_symbols(&after, changed_files, &BTreeMap::new());
    let group_ids: BTreeSet<String> = old_groups
        .keys()
        .chain(new_groups.keys())
        .cloned()
        .collect();
    let mut plan: Plan<'_> = Vec::new();
    for id in &group_ids {
        let old = old_groups.remove(id).unwrap_or_default();
        let new = new_groups.remove(id).unwrap_or_default();
        pair_group(&old, &new, &mut identical, &mut plan);
    }

    let mut alias = BTreeMap::new();
    let mut changes = Vec::new();
    for (state, entry_before, entry_after) in plan {
        if let (Some(old), Some(new)) = (entry_before, entry_after) {
            if old.key != new.key {
                alias.insert(old.key.to_string(), new.key.to_string());
            }
        }
        if state == ChangeState::Unchanged {
            continue;
        }
        let symbol_before = entry_before.map(|entry| (entry.file, entry.symbol));
        let symbol_after = entry_after.map(|entry| (entry.file, entry.symbol));
        let key = entry_after
            .or(entry_before)
            .map(|entry| entry.key)
            .expect("one side has the symbol");
        let (file, symbol) = symbol_after
            .or(symbol_before)
            .expect("one side has the symbol");
        let (edges, definitions, tests) = if state == ChangeState::Removed {
            (&base.edges, &before, &base.tests)
        } else {
            (&head.edges, &after, &head.tests)
        };
        let mut direct_callers: Vec<CallerRef> = edges
            .direct_callers(key)
            .map(|caller| {
                let info = edges.calls.get(&(caller.clone(), key.to_string()));
                let caller_symbol = definitions.get(caller.as_str()).copied();
                let caller_file = caller.split_once('#').map_or("", |(file, _)| file);
                let test = tests.by_key.get(caller);
                CallerRef {
                    key: caller.clone(),
                    file: caller_file.to_string(),
                    line: info.map_or(0, |info| info.line),
                    is_test: test.is_some()
                        || is_test_symbol(caller_file, caller_symbol.map(|(_, s)| s)),
                    test_disabled: test.is_some_and(|case| case.disabled.is_some()),
                }
            })
            .collect();
        direct_callers.sort_by(|left, right| left.key.cmp(&right.key));
        changes.push(SymbolChange {
            key: key.to_string(),
            name: symbol.name.clone(),
            kind: symbol.kind,
            file: file.file.clone(),
            line: symbol.range.start_line,
            state,
            signature_before: symbol_before.map(|(_, s)| s.signature.clone()),
            signature_after: symbol_after.map(|(_, s)| s.signature.clone()),
            complexity_before: symbol_before
                .filter(|(_, s)| is_callable(s.kind))
                .and_then(|(f, s)| base_complexity.of_symbol(&f.file, s)),
            complexity_after: symbol_after
                .filter(|(_, s)| is_callable(s.kind))
                .and_then(|(f, s)| head_complexity.of_symbol(&f.file, s)),
            direct_callers,
            transitive_callers: edges.transitive_callers(key),
            weakest_basis: edges
                .weakest_basis(key)
                .map(|basis| basis.name().to_string()),
            is_test: is_test_symbol(&file.file, Some(symbol)),
            moved_from: None,
            coverage: None,
        });
    }
    changes.sort_by(SymbolChange::review_order);
    (changes, alias)
}

/// The changed symbols, their direct callers as context, and the calls
/// between them. A call is added when only the head has it, and removed when
/// only the base has it.
fn build_graph(
    base: &Side,
    head: &Side,
    symbols: &[SymbolChange],
    alias: &BTreeMap<String, String>,
) -> ChangeGraph {
    let unalias = |key: &String| alias.get(key).unwrap_or(key).clone();
    let base_calls: BTreeSet<(String, String)> = base
        .edges
        .calls
        .keys()
        .map(|(from, to)| (unalias(from), unalias(to)))
        .collect();
    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    let node_of = |key: &str, state: ChangeState| {
        let file = key.split_once('#').map_or(key, |(file, _)| file);
        GraphNode {
            key: key.to_string(),
            label: key
                .split_once('#')
                .map_or(key, |(_, name)| name)
                .to_string(),
            file: file.to_string(),
            component: component_of(file),
            state,
        }
    };
    for symbol in symbols {
        nodes.insert(symbol.key.clone(), node_of(&symbol.key, symbol.state));
    }
    for symbol in symbols {
        for caller in &symbol.direct_callers {
            let key = if symbol.state == ChangeState::Removed {
                unalias(&caller.key)
            } else {
                caller.key.clone()
            };
            nodes
                .entry(key.clone())
                .or_insert_with(|| node_of(&key, ChangeState::Unchanged));
        }
    }
    let state_of = |from: &str, to: &str| {
        let pair = (from.to_string(), to.to_string());
        match (
            base_calls.contains(&pair),
            head.edges.calls.contains_key(&pair),
        ) {
            (true, true) => ChangeState::Unchanged,
            (false, true) => ChangeState::Added,
            _ => ChangeState::Removed,
        }
    };
    let pairs: BTreeSet<&(String, String)> =
        base_calls.iter().chain(head.edges.calls.keys()).collect();
    let edges = pairs
        .into_iter()
        .filter(|(from, to)| nodes.contains_key(from) && nodes.contains_key(to))
        .map(|(from, to)| GraphEdge {
            from: from.clone(),
            to: to.clone(),
            state: state_of(from, to),
        })
        .collect();
    ChangeGraph {
        nodes: nodes.into_values().collect(),
        edges,
    }
}

/// Pairs the removed functions with the added functions, and writes the key at
/// the base to each added function that moved or that has a new name.
fn moved_functions(
    base: &Side,
    head: &Side,
    symbols: &mut [SymbolChange],
    renames: &BTreeMap<String, String>,
) -> Vec<Move> {
    let only_on = |side: &Side, state: ChangeState| -> Vec<(usize, Move, moves::Unit)> {
        let definitions = side.symbols();
        let mut contents: BTreeMap<&str, Option<Vec<u8>>> = BTreeMap::new();
        symbols
            .iter()
            .enumerate()
            .filter(|(_, change)| change.state == state && is_callable(change.kind))
            .filter_map(|(position, change)| {
                let (_, symbol) = definitions.get(change.key.as_str())?;
                let content = contents
                    .entry(change.file.as_str())
                    .or_insert_with(|| side.content(&change.file))
                    .as_deref()?;
                let file = match state {
                    ChangeState::Removed => renames.get(&change.file).unwrap_or(&change.file),
                    _ => &change.file,
                };
                let text = String::from_utf8_lossy(text_of(content, symbol));
                let place = Move {
                    file: change.file.clone(),
                    lines: (symbol.range.start_line, symbol.range.end_line),
                    name: change.name.clone(),
                    to_file: String::new(),
                    to_name: String::new(),
                };
                Some((position, place, moves::Unit::new(file, &change.name, &text)))
            })
            .collect()
    };
    let old = only_on(base, ChangeState::Removed);
    let new = only_on(head, ChangeState::Added);
    let units = |side: &[(usize, Move, moves::Unit)]| -> Vec<moves::Unit> {
        side.iter().map(|(_, _, unit)| unit.clone()).collect()
    };
    let partners = moves::pair(&units(&old), &units(&new));
    let mut found = Vec::new();
    for ((position, place, _), partner) in new.iter().zip(partners) {
        let Some((old_position, from, _)) = partner.map(|index| &old[index]) else {
            continue;
        };
        symbols[*position].moved_from = Some(symbols[*old_position].key.clone());
        found.push(Move {
            to_file: place.file.clone(),
            to_name: place.name.clone(),
            ..from.clone()
        });
    }
    found
}

/// The stubs and the debt comments of the changed files that the head has
/// more often than the base. A finding that only moved to a different line is
/// not new, and the same applies to a finding in a function that moved or that
/// has a new name. A debt comment is also not new when the same text is no
/// longer in a different file of the change.
fn new_findings(
    base: &Side,
    head: &Side,
    changed_files: &BTreeSet<String>,
    renames: &BTreeMap<String, String>,
    moves: &[Move],
    config: &Config,
) -> Result<Vec<NewFinding>> {
    type Key = (FindingKind, String, String);
    // The line, category and severity of the finding.
    type Facts = (u32, String, String);
    let collect = |side: &Side| -> Result<Vec<(Key, Facts)>> {
        let files = side.subset(changed_files);
        let context = AnalysisContext::new(&files, config, None)
            .with_content_source(Arc::new(side.source.clone()));
        let stubs = stubs::Analyzer::new().analyze(&context)?.stubs;
        let items = satd::Analyzer::default().analyze(&context)?.items;
        let mut found: Vec<(Key, Facts)> = Vec::new();
        for stub in stubs {
            let text = stub.snippet.trim().to_string();
            found.push((
                (FindingKind::Stub, stub.file, text),
                (
                    stub.line,
                    stub.category.as_str().to_string(),
                    stub.severity.to_string(),
                ),
            ));
        }
        for item in items {
            let text = item.text.trim().to_string();
            found.push((
                (FindingKind::Satd, item.file, text),
                (item.line, item.category, item.severity.name().to_string()),
            ));
        }
        Ok(found)
    };
    let places = moves::Places::new(moves);
    let mut old_counts: BTreeMap<Key, usize> = BTreeMap::new();
    for ((kind, file, text), (line, _, _)) in collect(base)? {
        let key = match places.around(&file, line) {
            Some(place) => (
                kind,
                place.to_file.clone(),
                moves::replace_word(&text, &place.name, &place.to_name),
            ),
            None => (kind, renames.get(&file).cloned().unwrap_or(file), text),
        };
        *old_counts.entry(key).or_default() += 1;
    }
    let mut take = |key: &Key| match old_counts.get_mut(key) {
        Some(count) if *count > 0 => {
            *count -= 1;
            true
        }
        _ => false,
    };
    let mut found = collect(head)?;
    found.sort();
    found.retain(|(key, _)| !take(key));

    let mut gone: BTreeMap<String, usize> = BTreeMap::new();
    for ((kind, _, text), count) in old_counts {
        if kind == FindingKind::Satd {
            *gone.entry(text).or_default() += count;
        }
    }
    found.retain(|((kind, _, text), _)| {
        match gone.get_mut(text).filter(|_| *kind == FindingKind::Satd) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        }
    });
    Ok(found
        .into_iter()
        .map(
            |((kind, file, detail), (line, category, severity))| NewFinding {
                category,
                severity,
                kind,
                file: file.replace('\\', "/"),
                line,
                detail,
            },
        )
        .collect())
}

fn relative_hotspot_path(root: &Path, file: &str) -> String {
    let path = Path::new(file);
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .trim_start_matches("./")
        .replace('\\', "/")
}

/// The severity of each hotspot of a directory, by path.
fn hotspots_of(directory: &Path) -> Option<BTreeMap<String, String>> {
    let analysis = hotspot::Analyzer::new().analyze_project(directory).ok()?;
    Some(
        analysis
            .hotspots
            .into_iter()
            .map(|entry| {
                (
                    relative_hotspot_path(directory, &entry.file),
                    entry.severity.to_string(),
                )
            })
            .collect(),
    )
}

/// Tells if a file of the directory differs from `HEAD`. When git cannot tell,
/// the answer is yes.
fn has_uncommitted_changes(directory: &Path) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--",
            ".",
        ])
        .output()
        .map(|output| !output.status.success() || !output.stdout.is_empty())
        .unwrap_or(true)
}

#[allow(clippy::too_many_arguments)]
fn file_entries(
    repo: &GitRepo,
    file_changes: &[crate::git::FileChange],
    base: &Side,
    head: &Side,
    renames: &BTreeMap<String, String>,
    symbols: &[SymbolChange],
    head_complexity: &ComplexityMap,
    hotspots: &BTreeMap<String, String>,
) -> Vec<FileChange> {
    let paths: Vec<String> = file_changes
        .iter()
        .map(|change| change.path.to_string_lossy().replace('\\', "/"))
        .collect();
    let owners = repo.file_churn(&paths).unwrap_or_default();
    let renamed: BTreeSet<&str> = renames.values().map(String::as_str).collect();
    let mut symbols_of: BTreeMap<&str, usize> = BTreeMap::new();
    for symbol in symbols {
        *symbols_of.entry(symbol.file.as_str()).or_default() += 1;
    }

    let mut files: Vec<FileChange> = file_changes
        .iter()
        .map(|change| {
            let file = change.path.to_string_lossy().replace('\\', "/");
            let state = match (
                base.tree_files.contains(&file),
                head.tree_files.contains(&file),
            ) {
                (false, true) if !renamed.contains(file.as_str()) => ChangeState::Added,
                (true, false) => ChangeState::Removed,
                _ => ChangeState::Changed,
            };
            let authors = owners
                .get(&file)
                .map(|entry| entry.authors().into_iter().map(String::from).collect())
                .unwrap_or_default();
            FileChange {
                symbols_changed: symbols_of.get(file.as_str()).copied().unwrap_or(0),
                max_cyclomatic: head_complexity.max_cyclomatic(&file),
                hotspot: hotspots.get(&file).cloned(),
                owners: authors,
                additions: change.additions,
                deletions: change.deletions,
                state,
                file,
            }
        })
        .collect();
    files.sort_by(|left, right| left.file.cmp(&right.file));
    files
}

fn summarize(
    symbols: &[SymbolChange],
    files: &[FileChange],
    new_findings: &[NewFinding],
    file_changes: &[crate::git::FileChange],
) -> Summary {
    let count = |state: ChangeState| symbols.iter().filter(|s| s.state == state).count();
    let changed_keys: BTreeSet<&str> = symbols.iter().map(|s| s.key.as_str()).collect();
    let affected: BTreeSet<&str> = symbols
        .iter()
        .flat_map(|symbol| symbol.direct_callers.iter())
        .map(|caller| caller.key.as_str())
        .filter(|key| !changed_keys.contains(key))
        .collect();
    let sum = |select: fn(&SymbolChange) -> Option<Complexity>| -> u32 {
        symbols
            .iter()
            .filter_map(select)
            .map(|c| c.cyclomatic)
            .sum()
    };
    let count_findings = |kind: FindingKind| new_findings.iter().filter(|f| f.kind == kind).count();
    Summary {
        files_changed: file_changes.len(),
        lines_added: file_changes.iter().map(|c| c.additions).sum(),
        lines_deleted: file_changes.iter().map(|c| c.deletions).sum(),
        symbols_added: count(ChangeState::Added),
        symbols_removed: count(ChangeState::Removed),
        symbols_changed: count(ChangeState::Changed),
        callers_affected: affected.len(),
        cyclomatic_before: sum(|s| s.complexity_before),
        cyclomatic_after: sum(|s| s.complexity_after),
        new_stubs: count_findings(FindingKind::Stub),
        new_satd: count_findings(FindingKind::Satd),
        new_complexity: count_findings(FindingKind::Complexity),
        hotspots_touched: files
            .iter()
            .filter(|file| matches!(file.hotspot.as_deref(), Some("critical" | "high")))
            .count(),
        ..Summary::default()
    }
}
