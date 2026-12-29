//! Complexity analyzer - cyclomatic and cognitive complexity.
//!
//! # Overview
//!
//! This analyzer computes two types of complexity metrics:
//!
//! - **Cyclomatic Complexity**: Counts the number of linearly independent paths through code.
//!   Based on McCabe (1976) "A Complexity Measure", IEEE TSE SE-2(4).
//!
//! - **Cognitive Complexity**: Measures how hard code is to understand, with penalties
//!   for nesting. Based on SonarSource's methodology.
//!   Reference: https://www.sonarsource.com/docs/CognitiveComplexity.pdf
//!
//! `docs/COMPLEXITY.md` gives the rules for each language.
//!
//! # Example
//!
//! ```no_run
//! use omen::analyzers::complexity::Analyzer;
//! use omen::core::{AnalysisContext, Analyzer as AnalyzerTrait, FileSet};
//! use omen::config::Config;
//!
//! let config = Config::default();
//! let files = FileSet::from_path(".", &config).unwrap();
//! let ctx = AnalysisContext::new(&files, &config, None);
//!
//! let analyzer = Analyzer::new();
//! let result = analyzer.analyze(&ctx).unwrap();
//! println!("Analyzed {} functions", result.summary.total_functions);
//! ```

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::core::{
    percentile, AnalysisContext, Analyzer as AnalyzerTrait, Error, Language, Result, SourceFile,
};
use crate::index::build::CodeIndex;
use crate::index::model::{ReferenceKind, ResolutionBasis, ResolutionStatus, Symbol};
use crate::parser::queries::{
    get_binary_expression_types, get_constant_node_types, get_decision_node_types,
    get_flat_node_types, get_logical_expression_types, get_nesting_node_types, get_operator,
    is_default_branch, is_guard_of_case, is_logical_operator, is_short_ternary,
};
use crate::parser::{self, FunctionNode, ParseResult, Parser};

use std::path::Path;

/// Maximum file size to analyze (1MB). Larger files are likely minified bundles.
const MAX_FILE_SIZE: u64 = 1_000_000;

fn check_size(path: &Path, bytes: u64) -> Result<()> {
    if bytes > MAX_FILE_SIZE {
        return Err(Error::FileTooLarge {
            path: path.to_path_buf(),
            bytes,
            limit: MAX_FILE_SIZE,
        });
    }
    Ok(())
}

/// Writes a warning with the names of the files over the size limit, for a
/// command whose output has no place for them. `files` are paths in `root`.
pub(crate) fn warn_over_size_limit<'a>(root: &Path, files: impl IntoIterator<Item = &'a Path>) {
    let mut names: Vec<String> = files
        .into_iter()
        .filter(|file| {
            std::fs::metadata(root.join(file)).is_ok_and(|data| data.len() > MAX_FILE_SIZE)
        })
        .map(|file| {
            file.strip_prefix(root)
                .unwrap_or(file)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    warn_files_without_complexity(&names);
}

/// Writes one warning for each file in a process, also when more than one
/// analyzer reads the complexity.
fn warn_files_without_complexity(names: &[String]) {
    static WRITTEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut written = WRITTEN.lock().unwrap_or_else(PoisonError::into_inner);
    let new: Vec<&str> = names
        .iter()
        .filter(|name| written.insert(name.to_string()))
        .map(String::as_str)
        .collect();
    if let Some(warning) = size_limit_warning(&new) {
        eprintln!("{warning}");
    }
}

fn size_limit_warning(names: &[&str]) -> Option<String> {
    let files = match names.len() {
        0 => return None,
        1 => "1 file is".to_string(),
        count => format!("{count} files are"),
    };
    Some(format!(
        "Warning: {files} over the size limit of {MAX_FILE_SIZE} bytes, so the complexity is not measured: {}",
        names.join(", ")
    ))
}

/// Complexity analyzer.
pub struct Analyzer {
    parser: Parser,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// Create a new complexity analyzer.
    pub fn new() -> Self {
        Self {
            parser: Parser::new(),
        }
    }

    /// Analyze complexity for a single file.
    pub fn analyze_file(&self, path: &std::path::Path) -> Result<FileResult> {
        // Skip files that are too large (likely minified bundles)
        if let Ok(metadata) = std::fs::metadata(path) {
            check_size(path, metadata.len())?;
        }
        let result = self.parser.parse_file(path)?;
        Ok(analyze_parse_result(&result))
    }

    /// Analyze complexity for file content (without reading from filesystem).
    pub fn analyze_content(&self, path: &Path, content: Vec<u8>) -> Result<FileResult> {
        // Skip files that are too large
        check_size(path, content.len() as u64)?;

        let language =
            Language::detect(path).ok_or_else(|| crate::core::Error::UnsupportedLanguage {
                path: path.to_path_buf(),
            })?;

        let source_file = SourceFile::from_content(path, language, content);
        let result = self.parser.parse_source(&source_file)?;
        Ok(analyze_parse_result(&result))
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "complexity"
    }

    fn description(&self) -> &'static str {
        "Calculate cyclomatic and cognitive complexity per function"
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let start = Instant::now();
        let total_files = ctx.files.len();
        let counter = Arc::new(AtomicUsize::new(0));

        // The name of a file over the size limit is in the place of its result.
        let measured: Vec<std::result::Result<FileResult, String>> = ctx
            .files
            .files()
            .par_iter()
            .filter_map(|path| {
                let result = if ctx.content_source.is_some() {
                    // Read via content source (e.g., git tree)
                    ctx.read_file(path)
                        .and_then(|content| self.analyze_content(path, content))
                } else {
                    // Read from filesystem using absolute path
                    let full_path = ctx.root.join(path);
                    self.analyze_file(&full_path)
                };

                // Report progress
                let current = counter.fetch_add(1, Ordering::Relaxed) + 1;
                ctx.report_progress(current, total_files);

                let file = path.to_string_lossy().to_string();
                match result {
                    Ok(result) => {
                        if result.syntax_error {
                            ctx.note_syntax_error(path);
                        }
                        Some(Ok(FileResult { file, ..result }))
                    }
                    Err(Error::FileTooLarge { .. }) => {
                        ctx.note_over_size_limit(path);
                        Some(Err(file))
                    }
                    Err(_) => None,
                }
            })
            .collect();
        let (mut results, mut skipped_files) = (Vec::new(), Vec::new());
        for result in measured {
            match result {
                Ok(result) => results.push(result),
                Err(file) => skipped_files.push(file),
            }
        }
        warn_files_without_complexity(&skipped_files);

        let mut summary = build_summary(&results);
        summary.files_over_size_limit = skipped_files.len();
        summary.skipped_files = skipped_files;
        let analysis = Analysis {
            files: results,
            summary,
        };

        tracing::info!(
            "Complexity analysis completed in {:?}: {} files, {} functions",
            start.elapsed(),
            analysis.summary.total_files,
            analysis.summary.total_functions
        );

        Ok(analysis)
    }
}

/// Full complexity analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    /// Per-file results.
    pub files: Vec<FileResult>,
    /// Aggregate summary.
    pub summary: AnalysisSummary,
}

/// A function that violated complexity thresholds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Violation {
    /// Function name.
    pub name: String,
    /// File path.
    pub file: String,
    /// Line number.
    pub line: u32,
    /// Cyclomatic complexity.
    pub cyclomatic: u32,
    /// Cognitive complexity.
    pub cognitive: u32,
}

impl Analysis {
    /// Check if any functions exceed the given thresholds.
    ///
    /// Returns Ok(()) if all functions are within thresholds.
    /// Returns Err with a list of violations if any function exceeds either threshold.
    pub fn check_thresholds(
        &self,
        max_cyclomatic: u32,
        max_cognitive: u32,
    ) -> std::result::Result<(), Vec<Violation>> {
        let violations: Vec<Violation> = self
            .files
            .iter()
            .flat_map(|file| {
                file.functions
                    .iter()
                    .filter(|func| {
                        func.metrics.cyclomatic > max_cyclomatic
                            || func.metrics.cognitive > max_cognitive
                    })
                    .map(|func| Violation {
                        name: func.name.clone(),
                        file: file.file.clone(),
                        line: func.start_line,
                        cyclomatic: func.metrics.cyclomatic,
                        cognitive: func.metrics.cognitive,
                    })
            })
            .collect();

        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }
}

/// Per-file complexity result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResult {
    /// File path.
    pub file: String,
    /// Detected language.
    pub language: String,
    /// Per-function results.
    pub functions: Vec<FunctionResult>,
    /// The tree of the file has a syntax error.
    #[serde(skip)]
    pub syntax_error: bool,
    /// Total cyclomatic complexity.
    pub total_cyclomatic: u32,
    /// Total cognitive complexity.
    pub total_cognitive: u32,
    /// Average cyclomatic complexity.
    pub avg_cyclomatic: f64,
    /// Average cognitive complexity.
    pub avg_cognitive: f64,
}

/// Per-function complexity result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionResult {
    /// Function name.
    pub name: String,
    /// Start line (1-indexed).
    pub start_line: u32,
    /// End line (1-indexed).
    pub end_line: u32,
    /// Complexity metrics.
    pub metrics: Metrics,
    /// The syntax makes the function test code. The path of the file is not
    /// a part of this value: the command adds it. See `docs/TEST_CODE.md`.
    #[serde(default)]
    pub is_test: bool,
}

/// Complexity metrics for a function.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metrics {
    /// Cyclomatic complexity.
    pub cyclomatic: u32,
    /// Cognitive complexity.
    pub cognitive: u32,
    /// Maximum nesting depth in the function itself. The functions around it
    /// do not add to this value.
    pub max_nesting: u32,
    /// Number of lines.
    pub lines: u32,
}

/// Analysis summary statistics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    /// Total files analyzed.
    pub total_files: usize,
    /// Total functions analyzed.
    pub total_functions: usize,
    /// Average cyclomatic complexity.
    pub avg_cyclomatic: f64,
    /// Average cognitive complexity.
    pub avg_cognitive: f64,
    /// Maximum cyclomatic complexity.
    pub max_cyclomatic: u32,
    /// Maximum cognitive complexity.
    pub max_cognitive: u32,
    /// P50 cyclomatic complexity.
    pub p50_cyclomatic: u32,
    /// P90 cyclomatic complexity.
    pub p90_cyclomatic: u32,
    /// P95 cyclomatic complexity.
    pub p95_cyclomatic: u32,
    /// P50 cognitive complexity.
    pub p50_cognitive: u32,
    /// P90 cognitive complexity.
    pub p90_cognitive: u32,
    /// P95 cognitive complexity.
    pub p95_cognitive: u32,
    /// The number of files over the size limit of 1 MB. They are not measured,
    /// and `total_files` does not count them.
    #[serde(default)]
    pub files_over_size_limit: usize,
    /// The names of these files, in the order of the path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_files: Vec<String>,
}

/// Analyze a parsed file and extract complexity metrics.
fn analyze_parse_result(result: &ParseResult) -> FileResult {
    let measures = FileMeasures::of(result);
    let mut file_result = FileResult {
        file: result.path.to_string_lossy().to_string(),
        language: result.language.to_string(),
        functions: Vec::with_capacity(measures.functions.len()),
        syntax_error: result.root_node().has_error(),
        total_cyclomatic: 0,
        total_cognitive: 0,
        avg_cyclomatic: 0.0,
        avg_cognitive: 0.0,
    };

    // The tree is here, thus the test code of the file costs no second parse.
    let test_lines = crate::index::test_code::test_lines_of_tree(
        result.root_node(),
        &result.source,
        result.language,
    );
    for measure in measures.functions {
        let func = &measure.function;
        let metrics = measure.metrics(func.start_line, func.end_line);
        file_result.total_cyclomatic += metrics.cyclomatic;
        file_result.total_cognitive += metrics.cognitive;

        file_result.functions.push(FunctionResult {
            is_test: crate::index::test_code::is_in_lines(&test_lines, func.start_line),
            name: measure.function.name,
            start_line: measure.function.start_line,
            end_line: measure.function.end_line,
            metrics,
        });
    }

    if !file_result.functions.is_empty() {
        let count = file_result.functions.len() as f64;
        file_result.avg_cyclomatic = file_result.total_cyclomatic as f64 / count;
        file_result.avg_cognitive = file_result.total_cognitive as f64 / count;
    }

    file_result
}

/// Analyze complexity for a definition of the shared index. The index holds
/// the parse result of the file in the same bytes, thus the body range of the
/// symbol locates the function node.
pub fn analyze_symbol_complexity(symbol: &Symbol, result: &ParseResult) -> Metrics {
    analyze_symbols_complexity([symbol], result)
        .pop()
        .unwrap_or_default()
}

/// The metrics of each symbol, in the order of `symbols`. It measures the
/// file in one walk; see [`analyze_symbol_complexity`].
pub fn analyze_symbols_complexity<'symbol>(
    symbols: impl IntoIterator<Item = &'symbol Symbol>,
    result: &ParseResult,
) -> Vec<Metrics> {
    let measures = FileMeasures::of(result);
    let lines = measures.by_line();
    let bodies = measures.by_body();
    symbols
        .into_iter()
        .map(|symbol| {
            let line = symbol.range.start_line;
            let body = symbol
                .body_range
                .map(|body| (body.start_byte, body.end_byte));
            // The body identifies the function also when more than one
            // function starts on the line, as in minified code. Without a
            // body, the innermost function that starts on the line or
            // contains it is the function.
            let position = body
                .and_then(|body| bodies.get(&body))
                .or_else(|| lines.get(&line))
                .copied()
                .or_else(|| {
                    measures.functions.iter().rposition(|measure| {
                        measure.function.start_line <= line && line <= measure.function.end_line
                    })
                });
            match position {
                Some(position) => measures.functions[position].metrics(line, symbol.range.end_line),
                None => Measure::default().metrics(line, symbol.range.end_line),
            }
        })
        .collect()
}

/// The structure of a file for the Technical Debt Gradient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStructure {
    /// The largest cyclomatic complexity of a function. The code outside the
    /// functions counts as one function, because a script can have no function.
    pub max_cyclomatic: u32,
    /// The largest `Metrics::max_nesting` of a function, or of the code
    /// outside the functions.
    pub max_nesting: u32,
}

/// The structure of the file, from the measures of `omen complexity`.
pub fn structure_of_file(result: &ParseResult) -> FileStructure {
    let measures = FileMeasures::without_recursion(result);
    let units = || std::iter::once(&measures.outside).chain(&measures.functions);
    FileStructure {
        max_cyclomatic: units().map(|unit| 1 + unit.decisions).max().unwrap_or(1),
        max_nesting: units().map(|unit| unit.max_nesting).max().unwrap_or(0),
    }
}

/// The measures of one function, or of the code outside the functions.
#[derive(Debug, Default)]
struct Measure {
    function: FunctionNode,
    decisions: u32,
    cognitive: u32,
    max_nesting: u32,
    /// The nesting level at which the code of the function starts.
    start_depth: u32,
    /// A function in this function is one level deeper. See `is_transparent`.
    raises_nesting: bool,
}

impl Measure {
    fn metrics(&self, start_line: u32, end_line: u32) -> Metrics {
        Metrics {
            cyclomatic: 1 + self.decisions,
            cognitive: self.cognitive,
            max_nesting: self.max_nesting,
            lines: end_line.saturating_sub(start_line) + 1,
        }
    }
}

/// The measures of a file, from one walk of the tree.
///
/// Each node adds to one function: the nearest function around it that the
/// reports show. A closure or a lambda that the reports do not show is a part
/// of the function that contains it. Thus no control flow of a function is
/// absent, and none counts two times.
struct FileMeasures {
    /// The code that is in no function.
    outside: Measure,
    /// The functions in the order of the source, as `parser::extract_functions`
    /// gives them.
    functions: Vec<Measure>,
}

/// What the walk knows about the node at one level of the cursor.
#[derive(Clone, Copy)]
struct Level<'tree> {
    node: tree_sitter::Node<'tree>,
    /// The function that contains the children of the node, as a position in
    /// `FileMeasures::functions`.
    function: Option<usize>,
    /// The nesting level of the children of the node.
    depth: u32,
}

impl FileMeasures {
    fn of(result: &ParseResult) -> Self {
        let (mut measures, candidates) = Self::walk(result);
        if !candidates.is_empty() {
            for position in measures.recursive_functions(result, &candidates) {
                measures.functions[position].cognitive += 1;
            }
        }
        measures
    }

    /// The measures without the increment of the cognitive complexity for
    /// recursion. This needs no resolution of the calls.
    fn without_recursion(result: &ParseResult) -> Self {
        Self::walk(result).0
    }

    /// The measures, and the functions whose body has their own name.
    fn walk(result: &ParseResult) -> (Self, BTreeSet<usize>) {
        let (source, lang) = (result.source.as_slice(), result.language);
        let decision_types = get_decision_node_types(lang);
        let nesting_types = get_nesting_node_types(lang);
        let flat_types = get_flat_node_types(lang);
        let logical_types = get_logical_expression_types(lang);
        let constant_types = get_constant_node_types(lang);

        let mut measures = Self {
            outside: Measure::default(),
            functions: Vec::new(),
        };
        // The ancestors of the node of the cursor, the nearest last.
        // `Node::parent` searches from the root, so a call for each node is
        // quadratic in a deep tree.
        let mut levels: Vec<Level<'_>> = Vec::new();
        let mut runs = LogicalRuns::new(lang);
        let mut conditions = ConditionDepths::default();
        let mut own_names = OwnNames::default();
        let mut cursor = result.root_node().walk();

        loop {
            let node = cursor.node();
            let kind = node.kind();
            let level = levels.len();
            let parent = levels.last();
            let parent_kind = parent.map_or("", |parent| parent.node.kind());
            let function = parent.and_then(|parent| parent.function);
            let field = cursor.field_name();

            let operators = runs.visit(&node, source, level);
            let depth = conditions.depth(
                parent.map_or(0, |parent| parent.depth),
                kind,
                parent_kind,
                field,
                level,
                lang,
            );
            let mut inside = Level {
                node,
                function,
                depth,
            };

            let ancestors = levels.iter().rev().map(|level| level.node);
            if let Some(found) = parser::function_at(&node, function.is_some(), ancestors, result) {
                // A function in a different function is one nesting level
                // deeper than its place there.
                let start_depth = match function {
                    Some(outer) => depth + u32::from(measures.functions[outer].raises_nesting),
                    None => 0,
                };
                inside.function = Some(measures.functions.len());
                inside.depth = start_depth;
                own_names.enter(&found, level, measures.functions.len());
                measures.functions.push(Measure {
                    function: found,
                    start_depth,
                    raises_nesting: !is_transparent(&node, lang),
                    ..Measure::default()
                });
            } else {
                let measure = match function {
                    Some(function) => &mut measures.functions[function],
                    None => &mut measures.outside,
                };
                measure.max_nesting = measure
                    .max_nesting
                    .max(depth.saturating_sub(measure.start_depth));

                // Requires `is_named()`: in grammars where a statement kind
                // is a bare keyword (Ruby `if`, `while`, `case`), the keyword
                // token has the kind of its statement.
                if node.is_named()
                    && decision_types.contains(&kind)
                    && !is_guard_of_case(kind, parent_kind)
                    && !is_default_branch(&node, source, lang)
                {
                    measure.decisions += 1;
                }
                if !node.is_named()
                    && is_logical_operator(kind)
                    && logical_types.contains(&parent_kind)
                {
                    measure.decisions += 1;
                }

                measure.cognitive += operators;
                let branch = if node.is_named() && parent.is_some() {
                    chain_branch(kind, parent_kind, field, lang)
                } else {
                    ChainBranch::None
                };
                // An `else` body without braces adds 1 for the `else`, and
                // the body then gets its own score below.
                if branch == ChainBranch::BareElse {
                    measure.cognitive += 1;
                }
                if branch == ChainBranch::ElseIf {
                    // SonarSource gives `else if` +1, with no nesting
                    // increment. An `else_clause` parent already added the +1.
                    if parent_kind != "else_clause" {
                        measure.cognitive += 1;
                    }
                } else if is_nesting_node(&node, nesting_types, lang) {
                    measure.cognitive += 1 + depth;
                    inside.depth += 1;
                } else if node.is_named()
                    && flat_types.contains(&kind)
                    && !is_jump_without_label(&node, source, lang)
                    && !is_else_of_case(kind, parent_kind)
                {
                    measure.cognitive += 1;
                } else if function.is_some() && parser::is_anonymous_function(&node, source, lang) {
                    inside.depth += 1;
                }
                own_names.visit(&node, source);
            }

            if !constant_types.contains(&kind) && cursor.goto_first_child() {
                levels.push(inside);
                continue;
            }
            // A function without a child has no level to leave.
            own_names.leave(level);
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return (measures, own_names.found);
                }
                levels.pop();
                own_names.leave(levels.len());
            }
        }
    }

    /// The first function for each body.
    fn by_body(&self) -> HashMap<(usize, usize), usize> {
        let mut positions = HashMap::new();
        for (position, measure) in self.functions.iter().enumerate() {
            if let Some(body) = measure.function.body_byte_range {
                positions.entry(body).or_insert(position);
            }
        }
        positions
    }

    /// The last function, thus the innermost, for each start line.
    fn by_line(&self) -> HashMap<u32, usize> {
        self.functions
            .iter()
            .enumerate()
            .map(|(position, measure)| (measure.function.start_line, position))
            .collect()
    }

    /// The functions of `candidates` that call themselves.
    ///
    /// The shared index resolves the calls of the file, thus a local name, an
    /// overload, or a different receiver is not a recursion. A call counts
    /// only when the evidence selects one definition: a call on a value of an
    /// unknown type does not count. The call can be in a function that the
    /// recursive function contains.
    fn recursive_functions(
        &self,
        result: &ParseResult,
        candidates: &BTreeSet<usize>,
    ) -> BTreeSet<usize> {
        let index = CodeIndex::of_file(result);
        let Some(facts) = index.files.first() else {
            return BTreeSet::new();
        };
        let bodies = self.by_body();
        // The body and the position here of each symbol that is a candidate.
        let symbols: HashMap<&str, (std::ops::Range<usize>, usize)> = facts
            .symbols
            .iter()
            .filter_map(|symbol| {
                let body = symbol.body_range?;
                let range = body.start_byte..body.end_byte;
                let position = *bodies.get(&(range.start, range.end))?;
                candidates
                    .contains(&position)
                    .then_some((symbol.key.as_str(), (range, position)))
            })
            .collect();
        facts
            .references
            .iter()
            .filter(|call| {
                call.kind == ReferenceKind::Call
                    && call.resolution.status == ResolutionStatus::UniqueCandidate
                    && !matches!(
                        call.resolution.basis,
                        None | Some(ResolutionBasis::NameOnly | ResolutionBasis::Implementation)
                    )
            })
            .flat_map(|call| {
                let at = call.name_range.start_byte;
                call.resolution
                    .candidates
                    .iter()
                    .filter_map(|key| symbols.get(key.as_str()))
                    .filter(move |(body, _)| body.contains(&at))
                    .map(|(_, position)| *position)
            })
            .collect()
    }
}

/// Finds the functions whose body has their own name. Only these functions
/// can call themselves, and only their file needs the resolution of the calls.
#[derive(Default)]
struct OwnNames {
    /// The functions around the node: the level, the name, the start of the
    /// body, and the position. The nearest is the last.
    around: Vec<(usize, Option<Vec<u8>>, usize, usize)>,
    /// The positions in `around` for each name, the nearest last.
    by_name: HashMap<Vec<u8>, Vec<usize>>,
    found: BTreeSet<usize>,
}

impl OwnNames {
    fn enter(&mut self, function: &FunctionNode, level: usize, position: usize) {
        let name = function
            .binding_name
            .as_ref()
            .map(|name| name.as_bytes().to_vec());
        if let Some(name) = &name {
            self.by_name
                .entry(name.clone())
                .or_default()
                .push(self.around.len());
        }
        let body = function.body_byte_range.map_or(0, |(start, _)| start);
        self.around.push((level, name, body, position));
    }

    fn visit(&mut self, node: &tree_sitter::Node<'_>, source: &[u8]) {
        if self.by_name.is_empty() || !node.is_named() || node.child_count() != 0 {
            return;
        }
        let nearest = self.by_name.get(&source[node.byte_range()]);
        let Some(index) = nearest.and_then(|around| around.last()) else {
            return;
        };
        let (_, _, body, position) = &self.around[*index];
        if *body <= node.start_byte() {
            self.found.insert(*position);
        }
    }

    /// The walk leaves the node at `level`.
    fn leave(&mut self, level: usize) {
        if self.around.last().is_none_or(|(at, ..)| *at != level) {
            return;
        }
        let Some((_, Some(name), ..)) = self.around.pop() else {
            return;
        };
        if let Some(around) = self.by_name.get_mut(&name) {
            around.pop();
            if around.is_empty() {
                self.by_name.remove(&name);
            }
        }
    }
}

/// Whether a function in this function is at the nesting level of this
/// function. The Cognitive Complexity paper gives two cases ("Compensating
/// usages"):
///
/// - A JavaScript function that contains only declarations at its top level
///   is a namespace or a class. A statement with a structural increment there
///   makes it a usual function.
/// - A Python decorator contains only a nested function and a `return`.
fn is_transparent(function: &tree_sitter::Node<'_>, lang: Language) -> bool {
    let Some(body) = function.child_by_field_name("body") else {
        return false;
    };
    let mut cursor = body.walk();
    let statements: Vec<_> = body
        .named_children(&mut cursor)
        .filter(|statement| !statement.is_extra())
        .collect();
    match lang {
        Language::Python => {
            let [nested, last] = statements.as_slice() else {
                return false;
            };
            let nested = match nested.kind() {
                "decorated_definition" => nested.child_by_field_name("definition"),
                _ => Some(*nested),
            };
            nested.is_some_and(|nested| nested.kind() == "function_definition")
                && last.kind() == "return_statement"
        }
        Language::JavaScript | Language::TypeScript | Language::Tsx | Language::Jsx => {
            body.kind() == "statement_block"
                && !statements.is_empty()
                && statements.iter().all(is_js_declaration)
                && !statements
                    .iter()
                    .any(|statement| has_structural_increment(*statement, lang))
        }
        _ => false,
    }
}

/// Whether the statement only declares: a declaration, an assignment such as
/// `shop.open = function () {}`, or a directive such as `"use strict"`.
fn is_js_declaration(statement: &tree_sitter::Node<'_>) -> bool {
    match statement.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "class_declaration"
        | "abstract_class_declaration"
        | "lexical_declaration"
        | "variable_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration"
        | "empty_statement" => true,
        "expression_statement" => statement.named_child(0).is_some_and(|expression| {
            matches!(expression.kind(), "assignment_expression" | "string")
        }),
        _ => false,
    }
}

/// Whether the statement has a nesting construct outside the functions in it.
fn has_structural_increment(statement: tree_sitter::Node<'_>, lang: Language) -> bool {
    let function_types = parser::get_function_node_types(lang);
    let nesting_types = get_nesting_node_types(lang);
    let mut found = false;
    parser::walk_preorder(statement, |node| {
        if function_types.contains(&node.kind()) {
            return parser::Walk::SkipChildren;
        }
        if is_nesting_node(&node, nesting_types, lang) {
            found = true;
            return parser::Walk::Stop;
        }
        parser::Walk::Children
    });
    found
}

const IF_KINDS: &[&str] = &["if_statement", "if_expression"];

/// The kinds that have the condition of an `if` or of an `else if` in their
/// `condition` field. The Bash `elif_clause` has no such field, see
/// `ConditionDepths`.
const IF_CONDITION_OWNERS: &[&str] = &[
    "if_statement",
    "if_expression",
    "if",
    "unless",
    "if_modifier",
    "unless_modifier",
    "elif_clause",
    "else_if_clause",
    "elsif",
];

/// The nesting depth of each node of a walk. SonarSource reads the condition
/// of an `if` at the depth of the `if`, and only the branches are one level
/// deeper.
#[derive(Default)]
struct ConditionDepths {
    /// Whether the walk is after the `then` of the Bash `elif` clause at each
    /// cursor level.
    after_then_at_level: Vec<bool>,
}

impl ConditionDepths {
    /// The nesting depth of the node at the cursor level. `depth` is the depth
    /// that the parent gives to its children, and `field` is the field name of
    /// the node in its parent.
    fn depth(
        &mut self,
        depth: u32,
        kind: &str,
        parent_kind: &str,
        field: Option<&str>,
        level: usize,
        lang: Language,
    ) -> u32 {
        if level >= self.after_then_at_level.len() {
            self.after_then_at_level.resize(level + 16, false);
        }
        self.after_then_at_level[level] = false;
        let in_condition = if lang == Language::Bash && parent_kind == "elif_clause" && level != 0 {
            // The Bash clause has no `condition` field. Its condition is
            // before `then`.
            if kind == "then" {
                self.after_then_at_level[level - 1] = true;
            }
            !self.after_then_at_level[level - 1]
        } else {
            field == Some("condition") && IF_CONDITION_OWNERS.contains(&parent_kind)
        };
        if in_condition {
            depth.saturating_sub(1)
        } else {
            depth
        }
    }
}

/// The part that a node has in an `if` chain. `field` is the field name of
/// the node in its parent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChainBranch {
    /// An `if` that is all of the `else` branch of another `if`.
    ElseIf,
    /// An `else` body that the grammar puts directly in the `alternative`
    /// field of the `if`, without an `else` clause node (Go, Java, C#).
    BareElse,
    None,
}

fn chain_branch(kind: &str, parent_kind: &str, field: Option<&str>, lang: Language) -> ChainBranch {
    // These grammars have a clause kind for `else if`. An `if` in their
    // `else` body is a nested `if`.
    if matches!(lang, Language::Python | Language::Ruby | Language::Bash) {
        return ChainBranch::None;
    }
    let is_if = IF_KINDS.contains(&kind);
    if is_if && parent_kind == "else_clause" {
        return ChainBranch::ElseIf;
    }
    if field != Some("alternative") || !IF_KINDS.contains(&parent_kind) {
        return ChainBranch::None;
    }
    if is_if {
        ChainBranch::ElseIf
    } else if matches!(kind, "else_clause" | "else_if_clause" | "else") {
        // The clause adds its own 1 as a flat kind.
        ChainBranch::None
    } else {
        ChainBranch::BareElse
    }
}

/// Whether the node is the `else` of a Ruby `case`. The `case` adds 1 for
/// all of its branches, and Ruby uses one `else` kind for `if` and `case`.
fn is_else_of_case(kind: &str, parent_kind: &str) -> bool {
    kind == "else" && matches!(parent_kind, "case" | "case_match")
}

/// Whether the node is a `break` or `continue` that does not go to a label.
/// SonarSource counts only a jump to a label. PHP `break 2` leaves two loops,
/// as a jump to a label does. A Rust `break value` is not a label.
fn is_jump_without_label(node: &tree_sitter::Node<'_>, source: &[u8], lang: Language) -> bool {
    const JUMP_KINDS: &[&str] = &[
        "break_statement",
        "continue_statement",
        "break_expression",
        "continue_expression",
    ];
    if !JUMP_KINDS.contains(&node.kind()) {
        return false;
    }
    let mut cursor = node.walk();
    let has_label = node
        .named_children(&mut cursor)
        .any(|child| match child.kind() {
            "statement_identifier" | "label" | "label_name" => true,
            "identifier" => lang == Language::Java,
            "integer" | "parenthesized_expression" => php_jump_level(child, source) != Some(1),
            _ => false,
        });
    !has_label
}

/// The number of loops that a PHP `break` or `continue` leaves, such as 2 in
/// `break 2`, `break (2)`, or `break 0b10`.
fn php_jump_level(node: tree_sitter::Node<'_>, source: &[u8]) -> Option<u64> {
    let mut node = node;
    while node.kind() == "parenthesized_expression" {
        node = node.named_child(0)?;
    }
    match node.kind() {
        "integer" => {
            let text = node.utf8_text(source).ok()?.replace('_', "").to_lowercase();
            let (digits, radix) = if let Some(hex) = text.strip_prefix("0x") {
                (hex.to_string(), 16)
            } else if let Some(binary) = text.strip_prefix("0b") {
                (binary.to_string(), 2)
            } else if let Some(octal) = text.strip_prefix("0o") {
                (octal.to_string(), 8)
            } else if text.len() > 1 && text.starts_with('0') {
                (text[1..].to_string(), 8)
            } else {
                (text, 10)
            };
            u64::from_str_radix(&digits, radix).ok()
        }
        _ => None,
    }
}

/// Whether the node adds 1 plus the nesting, and raises the nesting level of
/// its children. Requires `is_named()`: in grammars where a statement kind is a
/// bare keyword, such as the Ruby `if`, the keyword token has the kind of its
/// statement.
fn is_nesting_node(node: &tree_sitter::Node<'_>, nesting_types: &[&str], lang: Language) -> bool {
    node.is_named() && nesting_types.contains(&node.kind()) && !is_short_ternary(node, lang)
}

/// The logical operator of the node: `&&`, `||`, `and`, or `or`.
fn logical_operator<'a>(
    node: &tree_sitter::Node<'a>,
    source: &'a [u8],
    logical_types: &[&str],
) -> Option<&'a str> {
    if !node.is_named() || !logical_types.contains(&node.kind()) {
        return None;
    }
    get_operator(node, source).filter(|operator| is_logical_operator(operator))
}

/// Whether the node is parentheses around one expression. Parentheses can
/// contain more than one: Bash expressions with commas between them, and
/// Ruby statements.
fn is_one_expression_in_parentheses(node: &tree_sitter::Node<'_>) -> bool {
    matches!(
        node.kind(),
        "parenthesized_expression" | "parenthesized_pattern" | "parenthesized_statements"
    ) && node
        .children(&mut node.walk())
        .filter(|child| child.is_named() && !child.is_extra())
        .count()
        == 1
}

/// The runs of like binary logical operators in one walk. SonarSource adds 1
/// for each run: 1 for `a && b && c`, and 2 for `a && b || c`. A run continues
/// in source order through the operator tokens of one expression. Parentheses
/// around an operand do not end the expression, so `a && (b && c)` has one
/// run. Each other node that is not a logical operator, such as a negation,
/// starts a new expression.
struct LogicalRuns<'a> {
    /// The kinds of the logical expressions of the language.
    logical_types: &'static [&'static str],
    /// The logical operator of the node at each cursor level.
    operator_at_level: Vec<Option<&'a str>>,
    /// The cursor level of the top node of the expression that the node at
    /// each level is a part of. A node that is not a part of a logical
    /// expression has none.
    top_at_level: Vec<Option<usize>>,
    /// The last operator token of the expression whose top node is at each
    /// level.
    last_at_level: Vec<Option<&'a str>>,
}

impl<'a> LogicalRuns<'a> {
    fn new(lang: Language) -> Self {
        Self {
            // A Bash list of commands is not a logical expression.
            logical_types: match lang {
                Language::Bash => get_binary_expression_types(lang),
                _ => get_logical_expression_types(lang),
            },
            operator_at_level: Vec::new(),
            top_at_level: Vec::new(),
            last_at_level: Vec::new(),
        }
    }

    /// Record the node at the cursor level. Give 1 if the node is an operator
    /// token that starts a new run.
    fn visit(&mut self, node: &tree_sitter::Node<'a>, source: &'a [u8], level: usize) -> u32 {
        if level >= self.operator_at_level.len() {
            let len = level + 16;
            self.operator_at_level.resize(len, None);
            self.top_at_level.resize(len, None);
            self.last_at_level.resize(len, None);
        }
        let (parent, parent_top) = match level.checked_sub(1) {
            Some(parent) => (self.operator_at_level[parent], self.top_at_level[parent]),
            None => (None, None),
        };
        let operator = logical_operator(node, source, self.logical_types);
        self.operator_at_level[level] = operator;
        if operator.is_some() {
            if parent_top.is_none() {
                self.last_at_level[level] = None;
            }
            self.top_at_level[level] = parent_top.or(Some(level));
            return 0;
        }
        // Parentheses around one expression are a part of the expression of
        // their parent.
        self.top_at_level[level] = parent_top.filter(|_| is_one_expression_in_parentheses(node));
        // The operator token of a logical node has the kind of the operator.
        let (Some(top), true) = (parent_top, parent == Some(node.kind())) else {
            return 0;
        };
        let new_run = self.last_at_level[top] != parent;
        self.last_at_level[top] = parent;
        u32::from(new_run)
    }
}

/// Build summary statistics from file results.
fn build_summary(results: &[FileResult]) -> AnalysisSummary {
    let mut summary = AnalysisSummary {
        total_files: results.len(),
        ..Default::default()
    };

    let mut all_cyclomatic = Vec::new();
    let mut all_cognitive = Vec::new();
    let mut total_cyclomatic: u64 = 0;
    let mut total_cognitive: u64 = 0;

    for file in results {
        summary.total_functions += file.functions.len();

        for func in &file.functions {
            all_cyclomatic.push(func.metrics.cyclomatic);
            all_cognitive.push(func.metrics.cognitive);
            total_cyclomatic += func.metrics.cyclomatic as u64;
            total_cognitive += func.metrics.cognitive as u64;

            if func.metrics.cyclomatic > summary.max_cyclomatic {
                summary.max_cyclomatic = func.metrics.cyclomatic;
            }
            if func.metrics.cognitive > summary.max_cognitive {
                summary.max_cognitive = func.metrics.cognitive;
            }
        }
    }

    if summary.total_functions > 0 {
        summary.avg_cyclomatic = total_cyclomatic as f64 / summary.total_functions as f64;
        summary.avg_cognitive = total_cognitive as f64 / summary.total_functions as f64;
    }

    // Calculate percentiles
    if !all_cyclomatic.is_empty() {
        all_cyclomatic.sort_unstable();
        all_cognitive.sort_unstable();

        summary.p50_cyclomatic = percentile(&all_cyclomatic, 50.0);
        summary.p90_cyclomatic = percentile(&all_cyclomatic, 90.0);
        summary.p95_cyclomatic = percentile(&all_cyclomatic, 95.0);
        summary.p50_cognitive = percentile(&all_cognitive, 50.0);
        summary.p90_cognitive = percentile(&all_cognitive, 90.0);
        summary.p95_cognitive = percentile(&all_cognitive, 95.0);
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The complexity analysis does not read Vue components yet: the
    /// functions of a template are not functions of the script.
    #[test]
    fn test_a_component_is_not_analyzed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("App.vue");
        std::fs::write(&path, "<template><p @click=\"() => go()\"/></template>\n<script setup>\nfunction go() {}\n</script>\n").unwrap();
        assert!(Analyzer::new().analyze_file(&path).is_err());
    }

    /// A file over the size limit is not in the result, thus the summary names
    /// it: for the working tree and for the tree of a commit.
    #[test]
    fn test_the_summary_names_each_file_over_the_size_limit() {
        let directory = tempfile::tempdir().unwrap();
        let line = "function f() { if (a) { b(); } }\n";
        let over = line.repeat(MAX_FILE_SIZE as usize / line.len() + 1);
        let limit = format!("{line}{}", " ".repeat(MAX_FILE_SIZE as usize - line.len()));
        for (name, text) in [
            ("z.js", over.as_str()),
            ("b.py", over.as_str()),
            ("limit.js", limit.as_str()),
            ("small.js", line),
        ] {
            std::fs::write(directory.path().join(name), text).unwrap();
        }
        let config = crate::config::Config::default();
        let files = crate::core::FileSet::from_path(directory.path(), &config).unwrap();
        let context = || AnalysisContext::new(&files, &config, Some(directory.path()));
        let tree = Arc::new(crate::core::FilesystemSource::new(directory.path()));
        for context in [context(), context().with_content_source(tree)] {
            let analysis = Analyzer::new().analyze(&context).unwrap();
            assert_eq!(analysis.summary.files_over_size_limit, 2);
            assert_eq!(analysis.summary.skipped_files, ["b.py", "z.js"]);
            assert_eq!(analysis.summary.total_files, 2);
            let names: Vec<&str> = analysis.files.iter().map(|file| &*file.file).collect();
            assert_eq!(names, ["limit.js", "small.js"]);
        }
    }

    #[test]
    fn test_the_size_limit_warning_has_the_count_and_the_names() {
        assert_eq!(size_limit_warning(&[]), None);
        assert_eq!(
            size_limit_warning(&["a.js"]).unwrap(),
            "Warning: 1 file is over the size limit of 1000000 bytes, so the complexity is not measured: a.js"
        );
        let two = size_limit_warning(&["a.js", "b.js"]).unwrap();
        assert!(two.starts_with("Warning: 2 files are"), "{two}");
        assert!(two.ends_with(": a.js, b.js"), "{two}");
    }

    #[test]
    fn test_metrics_default() {
        let metrics = Metrics::default();
        assert_eq!(metrics.cyclomatic, 0);
        assert_eq!(metrics.cognitive, 0);
    }

    #[test]
    fn test_check_thresholds_passes_when_under() {
        let analysis = Analysis {
            files: vec![FileResult {
                syntax_error: false,
                file: "test.rs".to_string(),
                language: "rust".to_string(),
                functions: vec![FunctionResult {
                    name: "simple_fn".to_string(),
                    start_line: 1,
                    end_line: 5,
                    metrics: Metrics {
                        cyclomatic: 5,
                        cognitive: 3,
                        max_nesting: 1,
                        lines: 5,
                    },
                    is_test: false,
                }],
                total_cyclomatic: 5,
                total_cognitive: 3,
                avg_cyclomatic: 5.0,
                avg_cognitive: 3.0,
            }],
            summary: AnalysisSummary::default(),
        };

        let result = analysis.check_thresholds(15, 15);
        assert!(result.is_ok());
    }

    #[test]
    fn test_check_thresholds_fails_when_cyclomatic_exceeded() {
        let analysis = Analysis {
            files: vec![FileResult {
                syntax_error: false,
                file: "test.rs".to_string(),
                language: "rust".to_string(),
                functions: vec![FunctionResult {
                    name: "complex_fn".to_string(),
                    start_line: 1,
                    end_line: 50,
                    metrics: Metrics {
                        cyclomatic: 20,
                        cognitive: 5,
                        max_nesting: 3,
                        lines: 50,
                    },
                    is_test: false,
                }],
                total_cyclomatic: 20,
                total_cognitive: 5,
                avg_cyclomatic: 20.0,
                avg_cognitive: 5.0,
            }],
            summary: AnalysisSummary::default(),
        };

        let result = analysis.check_thresholds(15, 15);
        assert!(result.is_err());
        let violations = result.unwrap_err();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].name, "complex_fn");
        assert_eq!(violations[0].cyclomatic, 20);
    }

    #[test]
    fn test_check_thresholds_fails_when_cognitive_exceeded() {
        let analysis = Analysis {
            files: vec![FileResult {
                syntax_error: false,
                file: "test.rs".to_string(),
                language: "rust".to_string(),
                functions: vec![FunctionResult {
                    name: "nested_fn".to_string(),
                    start_line: 1,
                    end_line: 30,
                    metrics: Metrics {
                        cyclomatic: 5,
                        cognitive: 25,
                        max_nesting: 5,
                        lines: 30,
                    },
                    is_test: false,
                }],
                total_cyclomatic: 5,
                total_cognitive: 25,
                avg_cyclomatic: 5.0,
                avg_cognitive: 25.0,
            }],
            summary: AnalysisSummary::default(),
        };

        let result = analysis.check_thresholds(15, 15);
        assert!(result.is_err());
        let violations = result.unwrap_err();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].cognitive, 25);
    }

    #[test]
    fn test_check_thresholds_multiple_violations() {
        let analysis = Analysis {
            files: vec![FileResult {
                syntax_error: false,
                file: "test.rs".to_string(),
                language: "rust".to_string(),
                functions: vec![
                    FunctionResult {
                        name: "ok_fn".to_string(),
                        start_line: 1,
                        end_line: 5,
                        metrics: Metrics {
                            cyclomatic: 3,
                            cognitive: 2,
                            max_nesting: 1,
                            lines: 5,
                        },
                        is_test: false,
                    },
                    FunctionResult {
                        name: "bad_fn1".to_string(),
                        start_line: 10,
                        end_line: 50,
                        metrics: Metrics {
                            cyclomatic: 20,
                            cognitive: 18,
                            max_nesting: 4,
                            lines: 40,
                        },
                        is_test: false,
                    },
                    FunctionResult {
                        name: "bad_fn2".to_string(),
                        start_line: 60,
                        end_line: 100,
                        metrics: Metrics {
                            cyclomatic: 10,
                            cognitive: 25,
                            max_nesting: 6,
                            lines: 40,
                        },
                        is_test: false,
                    },
                ],
                total_cyclomatic: 33,
                total_cognitive: 45,
                avg_cyclomatic: 11.0,
                avg_cognitive: 15.0,
            }],
            summary: AnalysisSummary::default(),
        };

        let result = analysis.check_thresholds(15, 15);
        assert!(result.is_err());
        let violations = result.unwrap_err();
        assert_eq!(violations.len(), 2);
    }

    #[test]
    fn test_percentile() {
        let sorted = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&sorted, 50.0), 6);
        assert_eq!(percentile(&sorted, 90.0), 9);
    }

    #[test]
    fn test_percentile_empty() {
        let sorted: Vec<u32> = vec![];
        assert_eq!(percentile(&sorted, 50.0), 0);
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "complexity");
    }

    // Language-specific complexity calculation tests

    fn parse_many_functions(count: usize) -> ParseResult {
        let code: String = (0..count)
            .map(|index| format!("function f{index}(x) {{ if (x) {{ g(); }} }}\n"))
            .collect();
        crate::parser::Parser::new()
            .parse(
                code.as_bytes(),
                Language::JavaScript,
                std::path::Path::new("a.js"),
            )
            .expect("Parse failed")
    }

    /// The node of each function comes from one walk of the file, not from a
    /// search from the root for each function.
    #[test]
    #[ignore = "timing: run in release"]
    fn timing_many_functions_in_one_file_are_measured_in_linear_time() {
        crate::index::timing::assert_scales_linearly("functions", 20_000, |size| {
            let result = parse_many_functions(size);
            let started = crate::index::timing::Stopwatch::start();
            let file = analyze_parse_result(&result);
            let elapsed = started.elapsed();
            assert_eq!(file.functions.len(), size);
            elapsed
        });
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_the_nesting_of_a_file_with_many_functions_is_linear() {
        crate::index::timing::assert_scales_linearly("functions", 20_000, |size| {
            let result = parse_many_functions(size);
            let started = crate::index::timing::Stopwatch::start();
            let nesting = structure_of_file(&result).max_nesting;
            let elapsed = started.elapsed();
            assert_eq!(nesting, 1);
            elapsed
        });
    }

    fn parse_and_analyze(code: &[u8], lang: Language, filename: &str) -> FileResult {
        let parser = crate::parser::Parser::new();
        let result = parser
            .parse(code, lang, std::path::Path::new(filename))
            .expect("Parse failed");
        analyze_parse_result(&result)
    }

    #[test]
    fn test_complexity_rust_simple_function() {
        let code = b"fn simple() { let x = 1; }";
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        // Cyclomatic: 1 (baseline for a simple function)
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_rust_if_statement() {
        let code = b"fn with_if(x: i32) { if x > 0 { return; } }";
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // Cyclomatic: 1 (baseline) + 1 (if) = 2
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_rust_match_expression() {
        let code = br#"
fn with_match(x: i32) -> &'static str {
    match x {
        0 => "zero",
        1 => "one",
        _ => "other",
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // Match expression counts as one decision point (the match itself)
        // Individual arms contribute to cognitive complexity via nesting
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_rust_nested_if() {
        let code = br#"
fn nested(x: i32, y: i32) {
    if x > 0 {
        if y > 0 {
            println!("both positive");
        }
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // Nested if should have higher cognitive complexity
        assert!(result.functions[0].metrics.cognitive >= 2);
        assert!(result.functions[0].metrics.max_nesting >= 2);
    }

    #[test]
    fn test_complexity_rust_impl_methods_are_measured_individually() {
        let code = br#"
struct Service;

impl Service {
    fn simple(&self) {
        println!("simple");
    }

    fn branchy(&self, x: i32) {
        if x > 0 {
            println!("positive");
        }
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        let simple = result
            .functions
            .iter()
            .find(|f| f.name == "simple")
            .expect("simple method should be extracted");
        let branchy = result
            .functions
            .iter()
            .find(|f| f.name == "branchy")
            .expect("branchy method should be extracted");

        assert_eq!(simple.metrics.cyclomatic, 1);
        assert!(branchy.metrics.cyclomatic > simple.metrics.cyclomatic);
    }

    #[test]
    fn test_complexity_impl_block_not_reported_as_function() {
        // Regression test: before the fix, impl_item nodes were returned by
        // find_function_at_line, causing the impl block itself to appear as a
        // function entry alongside the actual methods. After removing `impl_item`
        // from the predicate, only the individual methods should be extracted.
        let code = br#"
struct Counter;

impl Counter {
    fn increment(&mut self) {}
    fn reset(&mut self) {}
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");

        // The impl block "Counter" must not appear as a function entry
        let impl_entry = result.functions.iter().find(|f| f.name == "Counter");
        assert!(
            impl_entry.is_none(),
            "impl block should not be reported as a function, got: {:?}",
            result.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
        );

        // The actual methods must be present
        assert!(
            result.functions.iter().any(|f| f.name == "increment"),
            "increment method should be extracted"
        );
        assert!(
            result.functions.iter().any(|f| f.name == "reset"),
            "reset method should be extracted"
        );
    }

    #[test]
    fn test_complexity_go_simple_function() {
        let code = b"package main\n\nfunc simple() { x := 1 }";
        let result = parse_and_analyze(code, Language::Go, "test.go");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_go_if_else() {
        let code = br#"
package main

func withIfElse(x int) int {
    if x > 0 {
        return 1
    } else {
        return -1
    }
}
"#;
        let result = parse_and_analyze(code, Language::Go, "test.go");
        assert_eq!(result.functions.len(), 1);
        // if + else adds complexity
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_go_switch() {
        let code = br#"
package main

func withSwitch(x int) string {
    switch x {
    case 0:
        return "zero"
    case 1:
        return "one"
    default:
        return "other"
    }
}
"#;
        let result = parse_and_analyze(code, Language::Go, "test.go");
        assert_eq!(result.functions.len(), 1);
        // Switch statement counts as one decision point
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_go_for_loop() {
        let code = br#"
package main

func withLoop() {
    for i := 0; i < 10; i++ {
        println(i)
    }
}
"#;
        let result = parse_and_analyze(code, Language::Go, "test.go");
        assert_eq!(result.functions.len(), 1);
        // for loop adds complexity
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_python_simple_function() {
        let code = b"def simple():\n    x = 1";
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_python_if_elif_else() {
        let code = br#"
def classify(x):
    if x > 0:
        return "positive"
    elif x < 0:
        return "negative"
    else:
        return "zero"
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        // if + elif adds complexity
        assert!(result.functions[0].metrics.cyclomatic >= 3);
    }

    #[test]
    fn test_complexity_python_for_loop() {
        let code = br#"
def sum_list(items):
    total = 0
    for item in items:
        total += item
    return total
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_python_while_loop() {
        let code = br#"
def countdown(n):
    while n > 0:
        print(n)
        n -= 1
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_javascript_simple_function() {
        let code = b"function simple() { const x = 1; }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_javascript_ternary() {
        let code = b"function tern(x) { return x > 0 ? 'pos' : 'neg'; }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 1);
        // Ternary operator adds complexity
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_javascript_logical_and_or() {
        let code = b"function check(a, b) { if (a && b || !a) { return true; } return false; }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 1);
        // Logical operators add to cognitive complexity
        assert!(result.functions[0].metrics.cognitive >= 1);
    }

    #[test]
    fn test_complexity_typescript_simple_function() {
        let code = b"function simple(): void { const x: number = 1; }";
        let result = parse_and_analyze(code, Language::TypeScript, "test.ts");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_typescript_try_catch() {
        let code = br#"
function safeParse(json: string): any {
    try {
        return JSON.parse(json);
    } catch (e) {
        return null;
    }
}
"#;
        let result = parse_and_analyze(code, Language::TypeScript, "test.ts");
        assert_eq!(result.functions.len(), 1);
        // try-catch adds complexity
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_ruby_simple_method() {
        let code = b"def simple\n  x = 1\nend";
        let result = parse_and_analyze(code, Language::Ruby, "test.rb");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    #[test]
    fn test_complexity_ruby_if_unless() {
        let code = br#"
def check(x)
  if x > 0
    "positive"
  else
    "non-positive"
  end
end
"#;
        let result = parse_and_analyze(code, Language::Ruby, "test.rb");
        assert_eq!(result.functions.len(), 1);
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_complexity_ruby_case_when() {
        let code = br#"
def classify(x)
  case x
  when 0 then "zero"
  when 1 then "one"
  else "other"
  end
end
"#;
        let result = parse_and_analyze(code, Language::Ruby, "test.rb");
        assert_eq!(result.functions.len(), 1);
        // case with multiple when clauses
        assert!(result.functions[0].metrics.cyclomatic >= 3);
    }

    #[test]
    fn test_complexity_java_simple_method() {
        let code = b"class Test { void simple() { int x = 1; } }";
        let result = parse_and_analyze(code, Language::Java, "Test.java");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].name, "simple");
        assert_eq!(result.functions[0].metrics.cyclomatic, 1);
    }

    /// The Java grammar has no rule for `case null, default`.
    #[test]
    fn test_java_case_null_default_is_the_default_case() {
        for cases in [
            "default: return 2; case String s: return 1;",
            "case null, default: return 2; case String s: return 1;",
            "case String s -> { return 1; } case null, default -> { return 2; }",
        ] {
            let code = format!("class A {{ int f(Object o) {{ switch (o) {{ {cases} }} }} }}");
            let result = parse_and_analyze(code.as_bytes(), Language::Java, "A.java");
            assert_eq!(result.functions[0].metrics.cyclomatic, 2, "{cases}");
        }
        let code = b"class A { int f(Object o) { switch (o) { case null: return 2; case A.B, C: return 1; default: return 0; } } }";
        let result = parse_and_analyze(code, Language::Java, "A.java");
        assert_eq!(result.functions[0].metrics.cyclomatic, 3);
    }

    #[test]
    fn test_csharp_pattern_operators_are_logical_operators() {
        for (test, cyclomatic, cognitive) in [
            ("a > 2 && a < 4 || a == 7", 3, 2),
            ("a is > 2 and < 4 or 7", 3, 2),
            ("a is > 2 and < 4 and not 3", 3, 1),
            ("a is 1 or (2 or 3)", 3, 1),
            ("a is not 1", 1, 0),
            ("a is > 2 and < 4 && b", 3, 2),
        ] {
            let code = format!("class A {{ bool F(int a, bool b) {{ return {test}; }} }}");
            let result = parse_and_analyze(code.as_bytes(), Language::CSharp, "A.cs");
            let metrics = &result.functions[0].metrics;
            assert_eq!(
                (metrics.cyclomatic, metrics.cognitive),
                (cyclomatic, cognitive),
                "{test}"
            );
        }
        // The operator is in the pattern of a case.
        let code = b"class A { int F(int a) { switch (a) { case 1 or 2: return 1; default: return 0; } } }";
        let result = parse_and_analyze(code, Language::CSharp, "A.cs");
        assert_eq!(result.functions[0].metrics.cyclomatic, 3);
    }

    #[test]
    fn test_complexity_java_switch() {
        let code = br#"
class Test {
    String classify(int x) {
        switch (x) {
            case 0: return "zero";
            case 1: return "one";
            default: return "other";
        }
    }
}
"#;
        let result = parse_and_analyze(code, Language::Java, "Test.java");
        assert_eq!(result.functions.len(), 1);
        // Switch statement counts as one decision point
        assert!(result.functions[0].metrics.cyclomatic >= 2);
    }

    #[test]
    fn test_nesting_depth_multiple_levels() {
        let code = br#"
fn deeply_nested(x: i32, y: i32, z: i32) {
    if x > 0 {
        if y > 0 {
            if z > 0 {
                println!("all positive");
            }
        }
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // Should detect 3 levels of nesting
        assert!(result.functions[0].metrics.max_nesting >= 3);
    }

    #[test]
    fn test_multiple_functions_same_file() {
        let code = br#"
fn first() { let x = 1; }
fn second(x: i32) { if x > 0 { return; } }
fn third() { for i in 0..10 { println!("{}", i); } }
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 3);

        // Verify each function has correct name
        let names: Vec<_> = result.functions.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"first"));
        assert!(names.contains(&"second"));
        assert!(names.contains(&"third"));
    }

    /// Each probe has `if`, two `else if` branches, an `if` in the body of
    /// the second `else if`, and a last `else`. SonarSource gives the
    /// cognitive complexity 1 + 1 + 1 + (1 + 1) + 1 = 6. The nested `if` is
    /// at nesting level 1, so its body is at level 2.
    fn assert_else_if_chain(code: &str, lang: Language, filename: &str) {
        let result = parse_and_analyze(code.as_bytes(), lang, filename);
        assert_eq!(result.functions.len(), 1, "{filename}");
        let metrics = &result.functions[0].metrics;
        assert_eq!(metrics.cyclomatic, 5, "cyclomatic of {filename}");
        assert_eq!(metrics.cognitive, 6, "cognitive of {filename}");
        assert_eq!(metrics.max_nesting, 2, "max_nesting of {filename}");
    }

    #[test]
    fn test_else_if_chain_go() {
        assert_else_if_chain(
            "package p\nfunc f(x, y int) int {\n\tif x == 1 {\n\t\treturn 1\n\t} else if x == 2 {\n\t\treturn 2\n\t} else if x == 3 {\n\t\tif y == 1 {\n\t\t\treturn 4\n\t\t}\n\t\treturn 3\n\t} else {\n\t\treturn 0\n\t}\n}\n",
            Language::Go,
            "a.go",
        );
    }

    #[test]
    fn test_else_if_chain_rust() {
        assert_else_if_chain(
            "fn f(x: i32, y: i32) -> i32 {\n    if x == 1 { 1 } else if x == 2 { 2 } else if x == 3 { if y == 1 { return 4; } 3 } else { 0 }\n}\n",
            Language::Rust,
            "a.rs",
        );
    }

    #[test]
    fn test_else_if_chain_python() {
        assert_else_if_chain(
            "def f(x, y):\n    if x == 1:\n        return 1\n    elif x == 2:\n        return 2\n    elif x == 3:\n        if y == 1:\n            return 4\n        return 3\n    else:\n        return 0\n",
            Language::Python,
            "a.py",
        );
    }

    const ECMASCRIPT_ELSE_IF_CHAIN: &str = "function f(x, y) {\n  if (x == 1) { return 1; } else if (x == 2) { return 2; } else if (x == 3) { if (y == 1) { return 4; } return 3; } else { return 0; }\n}\n";

    #[test]
    fn test_else_if_chain_typescript() {
        assert_else_if_chain(ECMASCRIPT_ELSE_IF_CHAIN, Language::TypeScript, "a.ts");
    }

    #[test]
    fn test_else_if_chain_tsx() {
        assert_else_if_chain(ECMASCRIPT_ELSE_IF_CHAIN, Language::Tsx, "a.tsx");
    }

    #[test]
    fn test_else_if_chain_javascript() {
        assert_else_if_chain(ECMASCRIPT_ELSE_IF_CHAIN, Language::JavaScript, "a.js");
    }

    #[test]
    fn test_else_if_chain_jsx() {
        assert_else_if_chain(ECMASCRIPT_ELSE_IF_CHAIN, Language::Jsx, "a.jsx");
    }

    const BRACE_ELSE_IF_CHAIN: &str = "if (x == 1) { return 1; } else if (x == 2) { return 2; } else if (x == 3) { if (y == 1) { return 4; } return 3; } else { return 0; }";

    #[test]
    fn test_else_if_chain_java() {
        let code =
            format!("class A {{\n  int f(int x, int y) {{\n    {BRACE_ELSE_IF_CHAIN}\n  }}\n}}\n");
        assert_else_if_chain(&code, Language::Java, "A.java");
    }

    #[test]
    fn test_else_if_chain_csharp() {
        let code =
            format!("class A {{\n  int F(int x, int y) {{\n    {BRACE_ELSE_IF_CHAIN}\n  }}\n}}\n");
        assert_else_if_chain(&code, Language::CSharp, "A.cs");
    }

    #[test]
    fn test_else_if_chain_c() {
        let code = format!("int f(int x, int y) {{\n  {BRACE_ELSE_IF_CHAIN}\n}}\n");
        assert_else_if_chain(&code, Language::C, "a.c");
    }

    #[test]
    fn test_else_if_chain_cpp() {
        let code = format!("int f(int x, int y) {{\n  {BRACE_ELSE_IF_CHAIN}\n}}\n");
        assert_else_if_chain(&code, Language::Cpp, "a.cpp");
    }

    #[test]
    fn test_else_if_chain_ruby() {
        assert_else_if_chain(
            "def f(x, y)\n  if x == 1\n    1\n  elsif x == 2\n    2\n  elsif x == 3\n    if y == 1\n      return 4\n    end\n    3\n  else\n    0\n  end\nend\n",
            Language::Ruby,
            "a.rb",
        );
    }

    #[test]
    fn test_else_if_chain_php_elseif() {
        assert_else_if_chain(
            "<?php\nfunction f($x, $y) {\n  if ($x == 1) { return 1; } elseif ($x == 2) { return 2; } elseif ($x == 3) { if ($y == 1) { return 4; } return 3; } else { return 0; }\n}\n",
            Language::Php,
            "a.php",
        );
    }

    #[test]
    fn test_else_if_chain_php_else_if() {
        assert_else_if_chain(
            "<?php\nfunction f($x, $y) {\n  if ($x == 1) { return 1; } else if ($x == 2) { return 2; } else if ($x == 3) { if ($y == 1) { return 4; } return 3; } else { return 0; }\n}\n",
            Language::Php,
            "a.php",
        );
    }

    #[test]
    fn test_else_if_chain_bash() {
        assert_else_if_chain(
            "f() {\n  if [ \"$1\" = 1 ]; then\n    echo 1\n  elif [ \"$1\" = 2 ]; then\n    echo 2\n  elif [ \"$1\" = 3 ]; then\n    if [ \"$2\" = 1 ]; then\n      echo 4\n    fi\n    echo 3\n  else\n    echo 0\n  fi\n}\n",
            Language::Bash,
            "a.sh",
        );
    }

    /// An `if` in a braced `else` block is a real nested `if`. It is not an
    /// `else if`, so it gets the nesting increment.
    #[test]
    fn test_if_in_else_block_is_nested() {
        let code = "function f(x) {\n  if (x == 1) { return 1; } else { if (x == 2) { return 2; } }\n  return 0;\n}\n";
        let result = parse_and_analyze(code.as_bytes(), Language::TypeScript, "a.ts");
        let metrics = &result.functions[0].metrics;
        // if +1, else +1, nested if +1 +1 for nesting level 1.
        assert_eq!(metrics.cognitive, 4);
        assert_eq!(metrics.max_nesting, 2);
    }

    /// Each probe has an `if` in the `try` body, the `catch` body, and the
    /// `finally` body. SonarSource gives `try` and `finally` nothing and no
    /// nesting. A `catch` adds 1 and nests. The cognitive complexity is
    /// 1 + 1 + (1 + 1) + 1 = 5, and the `if` in the `catch` body has its body
    /// at nesting level 2.
    fn assert_try_catch(code: &str, lang: Language, filename: &str, expected: (u32, u32)) {
        let result = parse_and_analyze(code.as_bytes(), lang, filename);
        assert_eq!(result.functions.len(), 1, "{filename}");
        let metrics = &result.functions[0].metrics;
        assert_eq!(
            (metrics.cyclomatic, metrics.cognitive),
            expected,
            "cyclomatic and cognitive of {filename}"
        );
        assert_eq!(metrics.max_nesting, 2, "max_nesting of {filename}");
    }

    #[test]
    fn test_try_catch_python() {
        assert_try_catch(
            "def f(a, b, c):\n    try:\n        if a:\n            g()\n    except E:\n        if b:\n            h()\n    finally:\n        if c:\n            k()\n",
            Language::Python,
            "a.py",
            (5, 5),
        );
    }

    #[test]
    fn test_try_catch_ecmascript() {
        let code = "function f(a, b, c) {\n  try { if (a) { g(); } } catch (e) { if (b) { h(); } } finally { if (c) { k(); } }\n}\n";
        for (lang, filename) in [
            (Language::TypeScript, "a.ts"),
            (Language::Tsx, "a.tsx"),
            (Language::JavaScript, "a.js"),
            (Language::Jsx, "a.jsx"),
        ] {
            assert_try_catch(code, lang, filename, (5, 5));
        }
    }

    #[test]
    fn test_try_catch_java_and_csharp() {
        let code = "class A {\n  void f(boolean a, boolean b, boolean c) {\n    try { if (a) { g(); } } catch (E e) { if (b) { h(); } } finally { if (c) { k(); } }\n  }\n}\n";
        assert_try_catch(code, Language::Java, "A.java", (5, 5));
        assert_try_catch(code, Language::CSharp, "A.cs", (5, 5));
    }

    #[test]
    fn test_try_catch_cpp() {
        // C++ has no `finally`: 1 + 1 + (1 + 1) = 4.
        assert_try_catch(
            "void f(bool a, bool b) {\n  try { if (a) { g(); } } catch (int e) { if (b) { h(); } }\n}\n",
            Language::Cpp,
            "a.cpp",
            (4, 4),
        );
    }

    #[test]
    fn test_try_catch_ruby() {
        assert_try_catch(
            "def f(a, b, c)\n  begin\n    if a\n      g\n    end\n  rescue E\n    if b\n      h\n    end\n  ensure\n    if c\n      k\n    end\n  end\nend\n",
            Language::Ruby,
            "a.rb",
            (5, 5),
        );
    }

    #[test]
    fn test_try_catch_ruby_method_rescue() {
        // 1 + 1 + (1 + 1) = 4.
        assert_try_catch(
            "def f(a, b)\n  if a\n    g\n  end\nrescue E\n  if b\n    h\n  end\nend\n",
            Language::Ruby,
            "a.rb",
            (4, 4),
        );
    }

    #[test]
    fn test_try_catch_php() {
        assert_try_catch(
            "<?php\nfunction f($a, $b, $c) {\n  try { if ($a) { g(); } } catch (E $e) { if ($b) { h(); } } finally { if ($c) { k(); } }\n}\n",
            Language::Php,
            "a.php",
            (5, 5),
        );
    }

    fn assert_cognitive(code: &str, lang: Language, filename: &str, expected: u32) {
        let result = parse_and_analyze(code.as_bytes(), lang, filename);
        assert_eq!(result.functions.len(), 1, "{filename}: {code}");
        assert_eq!(
            result.functions[0].metrics.cognitive, expected,
            "{filename}: {code}"
        );
    }

    /// SonarSource adds 1 for a `goto` and for a `break` or `continue` to a
    /// label. A plain `break` or `continue` adds nothing. Each probe has one
    /// loop, which adds 1.
    #[test]
    fn test_jump_counts_only_with_a_label() {
        let cases: &[(Language, &str, &str, u32)] = &[
            (Language::TypeScript, "a.ts", "function f(xs) { for (const x of xs) { if (x) continue; break; } }", 3),
            (Language::JavaScript, "a.js", "function f(xs) { outer: for (const x of xs) { break outer; } }", 2),
            (Language::Java, "A.java", "class A { void f(int[] xs) { for (int x : xs) { continue; } } }", 1),
            (Language::Java, "A.java", "class A { void f(int[] xs) { outer: for (int x : xs) { continue outer; } } }", 2),
            (Language::CSharp, "A.cs", "class A { void F() { for (;;) { break; } } }", 1),
            (Language::CSharp, "A.cs", "class A { void F() { for (;;) { goto done; } done: ; } }", 2),
            (Language::C, "a.c", "void f(void) { for (;;) { break; } }", 1),
            (Language::C, "a.c", "void f(void) { for (;;) { goto done; } done: ; }", 2),
            (Language::Cpp, "a.cpp", "void f() { for (;;) { continue; } }", 1),
            (Language::Go, "a.go", "package p\nfunc f() { for { break } }\n", 1),
            (Language::Go, "a.go", "package p\nfunc f() {\nouter:\n\tfor { break outer }\n}\n", 2),
            (Language::Go, "a.go", "package p\nfunc f() {\n\tfor { goto done }\ndone:\n}\n", 2),
            (Language::Rust, "a.rs", "fn f() { loop { break; } }", 1),
            (Language::Rust, "a.rs", "fn f() -> i32 { loop { break 5; } }", 1),
            (Language::Rust, "a.rs", "fn f(x: i32) -> i32 { loop { break x; } }", 1),
            (Language::Rust, "a.rs", "fn f() { 'outer: loop { break 'outer; } }", 2),
            (Language::Python, "a.py", "def f(xs):\n    for x in xs:\n        break\n", 1),
            (Language::Ruby, "a.rb", "def f(x)\n  while x\n    break\n  end\nend\n", 1),
            (Language::Php, "a.php", "<?php\nfunction f($xs) { foreach ($xs as $x) { break; } }\n", 1),
            (Language::Php, "a.php", "<?php\nfunction f($xs) { foreach ($xs as $x) { continue 1; } }\n", 1),
            (Language::Php, "a.php", "<?php\nfunction f($xs) { foreach ($xs as $x) { foreach ($xs as $y) { break 2; } } }\n", 4),
        ];
        for (lang, filename, code, expected) in cases {
            assert_cognitive(code, *lang, filename, *expected);
        }
    }

    // SonarSource Cognitive Complexity specification tests
    // These tests verify the fix for:
    // 1. else/elif adding +1 only (no nesting penalty)
    // 2. logical operators (&&/||) counting in cognitive complexity

    #[test]
    fn test_cognitive_else_no_nesting_penalty() {
        // Per SonarSource spec: else adds +1 only, no nesting penalty
        let code = br#"
fn with_else(x: i32) -> i32 {
    if x > 0 {
        1
    } else {
        -1
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // if = +1 (base) + 0 (depth) = 1
        // else = +1 (flat, no depth penalty)
        // Total = 2
        assert_eq!(
            result.functions[0].metrics.cognitive, 2,
            "if + else should equal 2 (else should not get nesting penalty)"
        );
    }

    #[test]
    fn test_cognitive_nested_if_else() {
        // Nested structure: outer if, inner if + else
        let code = br#"
fn nested_if_else(x: i32, y: i32) -> i32 {
    if x > 0 {
        if y > 0 {
            1
        } else {
            2
        }
    } else {
        0
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // outer if = +1 + 0 = 1
        // inner if = +1 + 1 = 2
        // inner else = +1 (no depth)
        // outer else = +1 (no depth)
        // Total = 5
        assert_eq!(
            result.functions[0].metrics.cognitive, 5,
            "nested if/else expected 5"
        );
    }

    #[test]
    fn test_cognitive_logical_operators_js() {
        // Per SonarSource spec: each run of like operators adds +1 (no nesting penalty)
        let code = b"function check(a, b, c) { if (a && b || c) { return true; } return false; }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 1);
        // if = +1, the && run = +1, the || run = +1
        // Total = 3
        assert_eq!(
            result.functions[0].metrics.cognitive, 3,
            "if + && + || should equal 3"
        );
    }

    /// SonarSource adds 1 for each run of like binary logical operators, in
    /// source order. Parentheses do not end a run. A negation starts a new
    /// run. In each probe, `&` is the AND operator, `|` is the OR operator, and
    /// `!` is the negation of the language.
    const LOGICAL_RUNS: &[(&str, u32)] = &[
        ("a & b", 1),
        ("a & b & c", 1),
        ("a | b | c | d", 1),
        ("a & b | c", 2),
        ("a & b | c & d", 3),
        ("a | b & c | d", 3),
        ("a & b & c | d | e & g", 3),
        ("a & !(b & c)", 2),
        ("a & (b & c)", 1),
        ("a & (b | c) & d", 3),
    ];

    /// The function that holds a probe, the operand prefix, and the AND, OR,
    /// and negation spellings of each language.
    type LogicalSyntax = (
        Language,
        &'static str,
        fn(&str) -> String,
        &'static str,
        [&'static str; 3],
    );

    fn logical_syntaxes() -> Vec<LogicalSyntax> {
        let c_like = ["&&", "||", "!"];
        vec![
            (
                Language::JavaScript,
                "a.js",
                |e| format!("function f() {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::TypeScript,
                "a.ts",
                |e| format!("function f(): boolean {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::Tsx,
                "a.tsx",
                |e| format!("function f(): boolean {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::Jsx,
                "a.jsx",
                |e| format!("function f() {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::Java,
                "A.java",
                |e| format!("class A {{ boolean f() {{ return {e}; }} }}"),
                "",
                c_like,
            ),
            (
                Language::CSharp,
                "A.cs",
                |e| format!("class A {{ bool F() {{ return {e}; }} }}"),
                "",
                c_like,
            ),
            (
                Language::C,
                "a.c",
                |e| format!("int f(void) {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::Cpp,
                "a.cpp",
                |e| format!("bool f() {{ return {e}; }}"),
                "",
                c_like,
            ),
            (
                Language::Cpp,
                "a.cpp",
                |e| format!("bool f() {{ return {e}; }}"),
                "",
                ["and", "or", "not "],
            ),
            (
                Language::Go,
                "a.go",
                |e| format!("package p\nfunc f() bool {{ return {e} }}\n"),
                "",
                c_like,
            ),
            (
                Language::Rust,
                "a.rs",
                |e| format!("fn f() -> bool {{ {e} }}"),
                "",
                c_like,
            ),
            (
                Language::Php,
                "a.php",
                |e| format!("<?php\nfunction f() {{ return {e}; }}\n"),
                "$",
                c_like,
            ),
            (
                Language::Php,
                "a.php",
                |e| format!("<?php\nfunction f() {{ return {e}; }}\n"),
                "$",
                ["and", "or", "!"],
            ),
            (
                Language::Ruby,
                "a.rb",
                |e| format!("def f\n  {e}\nend\n"),
                "",
                c_like,
            ),
            (
                Language::Ruby,
                "a.rb",
                |e| format!("def f\n  {e}\nend\n"),
                "",
                ["and", "or", "not "],
            ),
            (
                Language::Python,
                "a.py",
                |e| format!("def f():\n    return {e}\n"),
                "",
                ["and", "or", "not "],
            ),
            (
                Language::Bash,
                "a.sh",
                |e| format!("f() {{\n  (( {e} ))\n}}\n"),
                "",
                c_like,
            ),
            (
                Language::Bash,
                "a.sh",
                |e| format!("f() {{\n  [[ {e} ]]\n}}\n"),
                "$",
                c_like,
            ),
        ]
    }

    fn spell_logical(probe: &str, prefix: &str, [and, or, not]: [&str; 3]) -> String {
        probe
            .split(' ')
            .map(|word| match word {
                "&" => and.to_string(),
                "|" => or.to_string(),
                _ => {
                    let negated = word.strip_prefix('!');
                    let word = negated.unwrap_or(word);
                    let open = word.len() - word.trim_start_matches('(').len();
                    let (parens, rest) = word.split_at(open);
                    let name = rest.trim_end_matches(')');
                    let close = &rest[name.len()..];
                    let not = if negated.is_some() { not } else { "" };
                    format!("{not}{parens}{prefix}{name}{close}")
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn test_cognitive_logical_operator_runs_per_language() {
        let mut failures = Vec::new();
        for (lang, filename, wrap, prefix, spelling) in logical_syntaxes() {
            for (probe, expected) in LOGICAL_RUNS {
                let code = wrap(&spell_logical(probe, prefix, spelling));
                let result = parse_and_analyze(code.as_bytes(), lang, filename);
                let cognitive: Vec<u32> = result
                    .functions
                    .iter()
                    .map(|f| f.metrics.cognitive)
                    .collect();
                if cognitive != [*expected] {
                    failures.push(format!(
                        "{lang:?} {cognitive:?}, expected {expected}: {code}"
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The probes of the whitepaper, and cases where the whitepaper says
    /// nothing and the value does not change.
    #[test]
    fn test_cognitive_logical_operator_runs_edge_cases() {
        let cases: &[(Language, &str, &str, u32)] = &[
            // The whitepaper: 1 for the `if` and 3 for the runs.
            (
                Language::Java,
                "A.java",
                "class A { void f() { if (a && b && c || d || e && g) { h(); } } }",
                4,
            ),
            // The whitepaper: 1 for the `||` and 1 for the ternary.
            (
                Language::Java,
                "A.java",
                "class A { int f() { return a || b ? 1 : 0; } }",
                2,
            ),
            // A run in a condition gets no nesting increment.
            (
                Language::JavaScript,
                "a.js",
                "function f() { if (a) { if (b && c && d) { g(); } } }",
                4,
            ),
            // Two arguments are two expressions, so each has its own run.
            (
                Language::JavaScript,
                "a.js",
                "function f() { return g(a && b, c && d); }",
                2,
            ),
            // Each spelling of an operator is a different operator.
            (
                Language::Php,
                "a.php",
                "<?php\nfunction f() { return $a && $b and $c; }\n",
                2,
            ),
            (
                Language::Cpp,
                "a.cpp",
                "bool f() { return a && b and c; }",
                2,
            ),
            // A null-coalescing operator is not a logical operator.
            (
                Language::JavaScript,
                "a.js",
                "function f() { return a ?? b ?? c; }",
                0,
            ),
            (
                Language::CSharp,
                "A.cs",
                "class A { object F() { return a ?? b && c; } }",
                1,
            ),
            // A Bash list of commands is not a logical expression.
            (Language::Bash, "a.sh", "f() {\n  g && h || k\n}\n", 0),
            // A comment in parentheses is not an expression.
            (
                Language::JavaScript,
                "a.js",
                "function f() { return a && (/* x */ b && c); }",
                1,
            ),
            // In Ruby, parentheses can contain more than one statement. Each
            // statement has its own run.
            (
                Language::Ruby,
                "a.rb",
                "def f\n  a && (b && c; d && e)\nend\n",
                3,
            ),
            // A Ruby operator that is not a logical operator adds nothing.
            (Language::Ruby, "a.rb", "def f\n  a + b - c\nend\n", 0),
            // In Bash, parentheses can contain more than one expression, with
            // commas between them. Each expression has its own run. The loop
            // adds 1.
            (
                Language::Bash,
                "a.sh",
                "f() {\n  for ((; a && (b && c, d && e); )); do :; done\n}\n",
                4,
            ),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code, expected) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let cognitive: Vec<u32> = result
                .functions
                .iter()
                .map(|f| f.metrics.cognitive)
                .collect();
            if cognitive != [*expected] {
                failures.push(format!(
                    "{lang:?} {cognitive:?}, expected {expected}: {code}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn test_cognitive_elif_no_nesting_penalty_py() {
        // Per SonarSource spec: elif adds +1 only, no nesting penalty
        let code = br#"
def classify(x):
    if x > 0:
        return "positive"
    elif x < 0:
        return "negative"
    else:
        return "zero"
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        // if = +1, elif = +1 (flat), else = +1 (flat)
        // Total = 3
        assert_eq!(
            result.functions[0].metrics.cognitive, 3,
            "if + elif + else should equal 3"
        );
    }

    #[test]
    fn test_cognitive_complex_nesting() {
        // Test deeply nested structure with proper depth penalties
        let code = br#"
fn complex(a: bool, b: bool, c: bool) {
    if a {
        if b {
            if c {
                println!("all true");
            }
        }
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // if a (depth 0) = +1 + 0 = 1
        // if b (depth 1) = +1 + 1 = 2
        // if c (depth 2) = +1 + 2 = 3
        // Total = 6
        assert_eq!(
            result.functions[0].metrics.cognitive, 6,
            "3 nested ifs should equal 6 (1+2+3)"
        );
    }

    fn assert_ternary_adds_one(code: &[u8], language: Language, file: &str) {
        let result = parse_and_analyze(code, language, file);
        assert_eq!(result.functions.len(), 1, "{language:?}");
        assert_eq!(
            result.functions[0].metrics.cyclomatic, 2,
            "{language:?}: a ternary must add exactly 1 to cyclomatic complexity"
        );
    }

    #[test]
    fn test_only_a_function_with_its_own_row_does_not_add_to_the_outer_function() {
        // A closure without a row is a part of the outer function. A local
        // function has a row.
        let cases: [(&[u8], Language, &str, u32); 4] = [
            (
                b"<?php\nfunction outer($x) {\n    $f = function($y) { return $y ? 1 : 0; };\n    return 0;\n}\n",
                Language::Php,
                "a.php",
                2,
            ),
            (
                b"class A { int outer(int x) { Function<Integer, Integer> f = y -> y > 0 ? 1 : 0; return 0; } }",
                Language::Java,
                "A.java",
                2,
            ),
            (
                b"class A { int Outer(int x) { int Local(int y) { return y > 0 ? 1 : 0; } return 0; } }",
                Language::CSharp,
                "A.cs",
                1,
            ),
            (
                b"class A { int Outer(int x) { var f = delegate(int y) { return y > 0 ? 1 : 0; }; return 0; } }",
                Language::CSharp,
                "B.cs",
                2,
            ),
        ];
        for (code, language, file, expected) in cases {
            let result = parse_and_analyze(code, language, file);
            let outer = result
                .functions
                .iter()
                .find(|function| function.name.eq_ignore_ascii_case("outer"))
                .unwrap_or_else(|| panic!("{language:?}: no outer function"));
            assert_eq!(outer.metrics.cyclomatic, expected, "{language:?}");
        }
    }

    #[test]
    fn test_ternary_adds_one_per_language() {
        let cases: [(&[u8], Language, &str); 11] = [
            (
                b"class A { int f(int x) { return x > 0 ? 1 : 0; } }",
                Language::Java,
                "A.java",
            ),
            (b"int f(int x) { return x ? 1 : 0; }", Language::C, "a.c"),
            (
                b"int f(int x) { return x ? 1 : 0; }",
                Language::Cpp,
                "a.cpp",
            ),
            (
                b"class A { int F(int x) { return x > 0 ? 1 : 0; } }",
                Language::CSharp,
                "A.cs",
            ),
            (
                b"function f(x) { return x > 0 ? 1 : 0; }",
                Language::JavaScript,
                "a.js",
            ),
            (
                b"function f(x: number) { return x > 0 ? 1 : 0; }",
                Language::TypeScript,
                "a.ts",
            ),
            (
                b"function f(x: number) { return x > 0 ? 1 : 0; }",
                Language::Tsx,
                "a.tsx",
            ),
            (
                b"<?php\nfunction f($x) { return $x > 0 ? 1 : 0; }\n",
                Language::Php,
                "a.php",
            ),
            (b"def f(x)\n  x > 0 ? 1 : 0\nend\n", Language::Ruby, "a.rb"),
            (
                b"def f(x):\n    return 1 if x > 0 else 0\n",
                Language::Python,
                "a.py",
            ),
            (
                b"f() {\n  echo $(( x > 0 ? 1 : 0 ))\n}\n",
                Language::Bash,
                "a.sh",
            ),
        ];
        for (code, language, file) in cases {
            assert_ternary_adds_one(code, language, file);
        }
    }

    /// SonarSource gives a ternary 1 plus the nesting, and a ternary raises
    /// the nesting level. Each language has three probes: a ternary, a
    /// ternary in a ternary, and a ternary in an `if`. The values are the
    /// cognitive complexity and the maximum nesting.
    #[test]
    fn test_cognitive_ternary_adds_one_and_nests_per_language() {
        let cases: &[(Language, &str, &str, (u32, u32))] = &[
            (Language::JavaScript, "a.js", "function f(a, b) { return a ? 1 : 0; }", (1, 1)),
            (Language::JavaScript, "a.js", "function f(a, b) { return a ? (b ? 2 : 1) : 0; }", (3, 2)),
            (Language::JavaScript, "a.js", "function f(a, b) { if (a) { return b ? 1 : 0; } return 0; }", (3, 2)),
            (Language::TypeScript, "a.ts", "function f(a: boolean, b: boolean) { return a ? 1 : 0; }", (1, 1)),
            (Language::TypeScript, "a.ts", "function f(a: boolean, b: boolean) { return a ? (b ? 2 : 1) : 0; }", (3, 2)),
            (Language::TypeScript, "a.ts", "function f(a: boolean, b: boolean) { if (a) { return b ? 1 : 0; } return 0; }", (3, 2)),
            (Language::Tsx, "a.tsx", "function F(s: boolean) { return <div>{s ? <a /> : <b />}</div>; }", (1, 1)),
            (Language::Tsx, "a.tsx", "function F(s: boolean, t: boolean) { return <div>{s ? (t ? <a /> : <b />) : <i />}</div>; }", (3, 2)),
            (Language::Tsx, "a.tsx", "function F(s: boolean, t: boolean) { if (s) { return <div>{t ? <a /> : <b />}</div>; } return null; }", (3, 2)),
            (Language::Jsx, "a.jsx", "function F(s) { return <div>{s ? <a /> : <b />}</div>; }", (1, 1)),
            (Language::Jsx, "a.jsx", "function F(s, t) { return <div>{s ? (t ? <a /> : <b />) : <i />}</div>; }", (3, 2)),
            (Language::Jsx, "a.jsx", "function F(s, t) { if (s) { return <div>{t ? <a /> : <b />}</div>; } return null; }", (3, 2)),
            (Language::Java, "A.java", "class A { int f(boolean a, boolean b) { return a ? 1 : 0; } }", (1, 1)),
            (Language::Java, "A.java", "class A { int f(boolean a, boolean b) { return a ? (b ? 2 : 1) : 0; } }", (3, 2)),
            (Language::Java, "A.java", "class A { int f(boolean a, boolean b) { if (a) { return b ? 1 : 0; } return 0; } }", (3, 2)),
            (Language::CSharp, "A.cs", "class A { int F(bool a, bool b) { return a ? 1 : 0; } }", (1, 1)),
            (Language::CSharp, "A.cs", "class A { int F(bool a, bool b) { return a ? (b ? 2 : 1) : 0; } }", (3, 2)),
            (Language::CSharp, "A.cs", "class A { int F(bool a, bool b) { if (a) { return b ? 1 : 0; } return 0; } }", (3, 2)),
            (Language::C, "a.c", "int f(int a, int b) { return a ? 1 : 0; }", (1, 1)),
            (Language::C, "a.c", "int f(int a, int b) { return a ? (b ? 2 : 1) : 0; }", (3, 2)),
            (Language::C, "a.c", "int f(int a, int b) { if (a) { return b ? 1 : 0; } return 0; }", (3, 2)),
            (Language::Cpp, "a.cpp", "int f(int a, int b) { return a ? 1 : 0; }", (1, 1)),
            (Language::Cpp, "a.cpp", "int f(int a, int b) { return a ? (b ? 2 : 1) : 0; }", (3, 2)),
            (Language::Cpp, "a.cpp", "int f(int a, int b) { if (a) { return b ? 1 : 0; } return 0; }", (3, 2)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b) { return $a ? 1 : 0; }\n", (1, 1)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b) { return $a ? ($b ? 2 : 1) : 0; }\n", (3, 2)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b) { if ($a) { return $b ? 1 : 0; } return 0; }\n", (3, 2)),
            (Language::Ruby, "a.rb", "def f(a, b)\n  a ? 1 : 0\nend\n", (1, 1)),
            (Language::Ruby, "a.rb", "def f(a, b)\n  a ? (b ? 2 : 1) : 0\nend\n", (3, 2)),
            (Language::Ruby, "a.rb", "def f(a, b)\n  if a\n    b ? 1 : 0\n  end\nend\n", (3, 2)),
            (Language::Python, "a.py", "def f(a, b):\n    return 1 if a else 0\n", (1, 1)),
            (Language::Python, "a.py", "def f(a, b):\n    return (2 if b else 1) if a else 0\n", (3, 2)),
            (Language::Python, "a.py", "def f(a, b):\n    if a:\n        return 1 if b else 0\n    return 0\n", (3, 2)),
            (Language::Bash, "a.sh", "f() {\n  echo $(( a ? 1 : 0 ))\n}\n", (1, 1)),
            (Language::Bash, "a.sh", "f() {\n  echo $(( a ? (b ? 2 : 1) : 0 ))\n}\n", (3, 2)),
            (Language::Bash, "a.sh", "f() {\n  if [ \"$a\" ]; then\n    echo $(( b ? 1 : 0 ))\n  fi\n}\n", (3, 2)),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code, expected) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let metrics: Vec<(u32, u32)> = result
                .functions
                .iter()
                .map(|f| (f.metrics.cognitive, f.metrics.max_nesting))
                .collect();
            if metrics != [*expected] {
                failures.push(format!(
                    "{lang:?} {metrics:?}, expected {expected:?}: {code}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The short ternary `a ?: b` of C, C++, and PHP has no middle operand.
    /// The whitepaper does not name it, so it adds nothing and does not nest.
    #[test]
    fn test_cognitive_short_ternary_adds_nothing() {
        let cases: &[(Language, &str, &str)] = &[
            (Language::C, "a.c", "int f(int a, int b) { return a ?: b; }"),
            (
                Language::Cpp,
                "a.cpp",
                "int f(int a, int b) { return a ?: b; }",
            ),
            (
                Language::Php,
                "a.php",
                "<?php\nfunction f($a, $b) { return $a ?: $b; }\n",
            ),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let metrics: Vec<(u32, u32)> = result
                .functions
                .iter()
                .map(|f| (f.metrics.cognitive, f.metrics.max_nesting))
                .collect();
            if metrics != [(0, 0)] {
                failures.push(format!("{lang:?} {metrics:?}: {code}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// SonarSource reads the condition of an `if` at the nesting level of
    /// the `if`. Only the branches are one level deeper. Each language has a
    /// structure in the condition of an `if`, and in the condition of an
    /// `else if`. The values are the cognitive complexity and the maximum
    /// nesting. Go has no structure that can be in a condition.
    #[test]
    fn test_cognitive_if_condition_has_the_nesting_of_the_if() {
        let cases: &[(Language, &str, &str, (u32, u32))] = &[
            (Language::JavaScript, "a.js", "function f(a, b, c) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::JavaScript, "a.js", "function f(a, b, c) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::TypeScript, "a.ts", "function f(a: boolean, b: boolean, c: boolean) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::TypeScript, "a.ts", "function f(a: boolean, b: boolean, c: boolean) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::Tsx, "a.tsx", "function f(a: boolean, b: boolean, c: boolean) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::Tsx, "a.tsx", "function f(a: boolean, b: boolean, c: boolean) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::Jsx, "a.jsx", "function f(a, b, c) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::Jsx, "a.jsx", "function f(a, b, c) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::Java, "A.java", "class A { void f(boolean a, boolean b, boolean c) { if (a ? b : c) { g(); } } }", (2, 1)),
            (Language::Java, "A.java", "class A { void f(boolean a, boolean b, boolean c) { if (a) { g(); } else if (b ? c : a) { g(); } } }", (3, 1)),
            (Language::CSharp, "A.cs", "class A { void F(bool a, bool b, bool c) { if (a ? b : c) { G(); } } }", (2, 1)),
            (Language::CSharp, "A.cs", "class A { void F(bool a, bool b, bool c) { if (a) { G(); } else if (b ? c : a) { G(); } } }", (3, 1)),
            (Language::CSharp, "A.cs", "class A { void F(int x, bool a, bool b) { if (x switch { 1 => a, _ => b }) { G(); } } }", (2, 1)),
            (Language::C, "a.c", "void f(int a, int b, int c) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::C, "a.c", "void f(int a, int b, int c) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::Cpp, "a.cpp", "void f(int a, int b, int c) { if (a ? b : c) { g(); } }", (2, 1)),
            (Language::Cpp, "a.cpp", "void f(int a, int b, int c) { if (a) { g(); } else if (b ? c : a) { g(); } }", (3, 1)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b, $c) { if ($a ? $b : $c) { g(); } }\n", (2, 1)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b, $c) { if ($a) { g(); } elseif ($b ? $c : $a) { g(); } }\n", (3, 1)),
            (Language::Php, "a.php", "<?php\nfunction f($a, $b, $c) { if ($a) { g(); } else if ($b ? $c : $a) { g(); } }\n", (3, 1)),
            (Language::Php, "a.php", "<?php\nfunction f($x, $a, $b) { if (match($x) { 1 => $a, default => $b }) { g(); } }\n", (2, 1)),
            (Language::Ruby, "a.rb", "def f(a, b, c)\n  if (a ? b : c)\n    g\n  end\nend\n", (2, 1)),
            (Language::Ruby, "a.rb", "def f(a, b, c)\n  unless (a ? b : c)\n    g\n  end\nend\n", (2, 1)),
            (Language::Ruby, "a.rb", "def f(a, b, c)\n  if a\n    g\n  elsif (b ? c : a)\n    g\n  end\nend\n", (3, 1)),
            (Language::Python, "a.py", "def f(a, b, c):\n    if (b if a else c):\n        g()\n", (2, 1)),
            (Language::Python, "a.py", "def f(a, b, c):\n    if a:\n        g()\n    elif (c if b else a):\n        g()\n", (3, 1)),
            (Language::Bash, "a.sh", "f() {\n  if (( a ? 1 : 0 )); then\n    g\n  fi\n}\n", (2, 1)),
            // The Bash `elif` clause has its condition before `then`, and its
            // body after it.
            (Language::Bash, "a.sh", "f() {\n  if true; then\n    g\n  elif (( a ? 1 : 0 )); then\n    g\n  fi\n}\n", (3, 1)),
            (Language::Bash, "a.sh", "f() {\n  if true; then\n    g\n  elif true; then\n    echo $(( a ? 1 : 0 ))\n  fi\n}\n", (4, 2)),
            (Language::Bash, "a.sh", "f() {\n  if true; then\n    g\n  elif true; then\n    g\n  elif (( a ? 1 : 0 )); then\n    g\n  fi\n}\n", (4, 1)),
            (Language::Rust, "a.rs", "fn f(a: bool, b: bool) { if if a { b } else { !b } { g(); } }", (3, 1)),
            (Language::Rust, "a.rs", "fn f(a: bool, x: u8) { if match x { 1 => a, _ => !a } { g(); } }", (2, 1)),
            (Language::Rust, "a.rs", "fn f(a: bool, x: u8) { if a { g(); } else if match x { 1 => a, _ => !a } { g(); } }", (3, 1)),
            // The condition of a loop, of a `switch`, and of a ternary is one
            // level deeper, as in the SonarSource Java analyzer.
            (Language::JavaScript, "a.js", "function f(a, b, c) { while (a ? b : c) { g(); } }", (3, 2)),
            (Language::JavaScript, "a.js", "function f(a) { switch (a ? 1 : 2) { default: g(); } }", (3, 2)),
            (Language::JavaScript, "a.js", "function f(a, b, c) { return (a ? b : c) ? 1 : 2; }", (3, 2)),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code, expected) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let metrics: Vec<(u32, u32)> = result
                .functions
                .iter()
                .map(|f| (f.metrics.cognitive, f.metrics.max_nesting))
                .collect();
            if metrics != [*expected] {
                failures.push(format!(
                    "{lang:?} {metrics:?}, expected {expected:?}: {code}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn test_complexity_python_conditional_expression() {
        let code = br#"
def pick(x):
    return 1 if x > 0 else 0
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 1);
        // baseline 1 + conditional_expression 1 = 2
        assert_eq!(
            result.functions[0].metrics.cyclomatic, 2,
            "Python ternary (conditional_expression) must count as a decision point"
        );
    }

    #[test]
    fn test_complexity_rust_while_let() {
        // while let parses as while_expression with a let_condition child
        // in tree-sitter-rust 0.23+, so it is already counted.
        let code = br#"
fn drain(v: &mut Vec<i32>) {
    while let Some(x) = v.pop() {
        println!("{}", x);
    }
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        // baseline 1 + while_expression 1 = 2
        assert_eq!(
            result.functions[0].metrics.cyclomatic, 2,
            "Rust while-let must count as a decision point (via while_expression)"
        );
    }

    /// Each probe has a `switch` or `match` with two cases and a default.
    /// McCabe gives one decision point for each case that is not the
    /// default, and none for the `switch` node, so the cyclomatic
    /// complexity is 1 + 2 = 3.
    /// SonarSource adds 1 and the nesting for the whole `switch`, `match`, or
    /// `case`, and nothing for each case. Each probe has a switch of three
    /// branches in an `if`: 1 for the `if` and 1 + 1 for the switch.
    #[test]
    fn test_cognitive_switch_counts_once() {
        let cases: &[(Language, &str, &str)] = &[
            (Language::TypeScript, "a.ts", "function f(c, x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } }"),
            (Language::JavaScript, "a.js", "function f(c, x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } }"),
            (Language::Tsx, "a.tsx", "function f(c, x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } }"),
            (Language::Java, "A.java", "class A { void f(boolean c, int x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } } }"),
            (Language::Java, "A.java", "class A { void f(boolean c, int x) { if (c) { switch (x) { case 0 -> g(); case 1 -> g(); default -> g(); } } } }"),
            (Language::Java, "A.java", "class A { int f(boolean c, int x) { if (c) { return switch (x) { case 0 -> 1; case 1 -> 2; default -> 3; }; } return 0; } }"),
            (Language::CSharp, "A.cs", "class A { void F(bool c, int x) { if (c) { switch (x) { case 0: G(); break; case 1: G(); break; default: G(); break; } } } }"),
            (Language::CSharp, "A.cs", "class A { int F(bool c, int x) { if (c) { return x switch { 0 => 1, 1 => 2, _ => 3 }; } return 0; } }"),
            (Language::C, "a.c", "void f(int c, int x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } }"),
            (Language::Cpp, "a.cpp", "void f(int c, int x) { if (c) { switch (x) { case 0: g(); break; case 1: g(); break; default: g(); } } }"),
            (Language::Go, "a.go", "package p\nfunc f(c bool, x int) { if c { switch x { case 0: g() ; case 1: g() ; default: g() } } }\n"),
            (Language::Go, "a.go", "package p\nfunc f(c bool, v any) { if c { switch v.(type) { case int: g() ; case string: g() ; default: g() } } }\n"),
            (Language::Go, "a.go", "package p\nfunc f(c bool, a, b chan int) { if c { select { case <-a: g() ; case <-b: g() ; default: g() } } }\n"),
            (Language::Rust, "a.rs", "fn f(c: bool, x: i32) { if c { match x { 0 => a(), 1 => b(), _ => d() } } }"),
            (Language::Python, "a.py", "def f(c, x):\n    if c:\n        match x:\n            case 0:\n                g()\n            case 1:\n                g()\n            case _:\n                g()\n"),
            (Language::Ruby, "a.rb", "def f(c, x)\n  if c\n    case x\n    when 0 then g\n    when 1 then g\n    else g\n    end\n  end\nend\n"),
            (Language::Ruby, "a.rb", "def f(c, x)\n  if c\n    case x\n    in 0 then g\n    in 1 then g\n    else g\n    end\n  end\nend\n"),
            (Language::Php, "a.php", "<?php\nfunction f($c, $x) { if ($c) { switch ($x) { case 0: g(); break; case 1: g(); break; default: g(); } } }\n"),
            (Language::Php, "a.php", "<?php\nfunction f($c, $x) { if ($c) { return match ($x) { 0 => 1, 1 => 2, default => 3 }; } return 0; }\n"),
            (Language::Bash, "a.sh", "f() {\n  if [ \"$c\" ]; then\n    case \"$x\" in\n      a) g ;;\n      b) g ;;\n      *) g ;;\n    esac\n  fi\n}\n"),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let cognitive: Vec<u32> = result
                .functions
                .iter()
                .map(|f| f.metrics.cognitive)
                .collect();
            if cognitive != [3] {
                failures.push(format!("{lang:?} {cognitive:?}: {code}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// A C# `foreach` is a loop: 1 decision point, and 1 + nesting for
    /// cognitive. A Python `with` is not a branch: it adds nothing.
    #[test]
    fn test_csharp_foreach_and_python_with() {
        let cases: &[(Language, &str, &str, u32, u32)] = &[
            (Language::CSharp, "A.cs", "class A { void F(bool c, int[] xs) { if (c) { foreach (var x in xs) { G(x); } } } }", 3, 3),
            (Language::Python, "a.py", "def f(c, p):\n    if c:\n        with open(p) as handle:\n            g(handle)\n", 2, 1),
        ];
        for (lang, filename, code, cyclomatic, cognitive) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            assert_eq!(result.functions.len(), 1, "{code}");
            let metrics = &result.functions[0].metrics;
            assert_eq!(
                (metrics.cyclomatic, metrics.cognitive),
                (*cyclomatic, *cognitive),
                "{code}"
            );
        }
    }

    /// The maximum nesting uses the nesting kinds of the cognitive
    /// complexity. Each probe has two nested constructs.
    #[test]
    fn test_max_nesting_uses_the_cognitive_nesting_kinds() {
        let cases: &[(Language, &str, &str)] = &[
            (Language::TypeScript, "a.ts", "function f(xs, c) { for (const x of xs) { do { g(); } while (c); } }"),
            (Language::JavaScript, "a.js", "function f(xs, c) { for (const x in xs) { do { g(); } while (c); } }"),
            (Language::Tsx, "a.tsx", "function f(xs, c) { for (const x of xs) { do { g(); } while (c); } }"),
            (Language::Java, "A.java", "class A { void f(int[] xs, boolean c) { for (int x : xs) { do { g(); } while (c); } } }"),
            (Language::Java, "A.java", "class A { void f(int x, boolean c) { switch (x) { case 0 -> { if (c) g(); } default -> g(); } } }"),
            (Language::CSharp, "A.cs", "class A { void F(int[] xs, bool c) { foreach (var x in xs) { do { G(); } while (c); } } }"),
            (Language::C, "a.c", "void f(int x, int c) { do { switch (x) { case 0: g(); } } while (c); }"),
            (Language::Cpp, "a.cpp", "void f(int x, int c) { do { switch (x) { case 0: g(); } } while (c); }"),
            (Language::Go, "a.go", "package p\nfunc f(x int, a chan int) { switch x { case 0: select { case <-a: g() } } }\n"),
            (Language::Go, "a.go", "package p\nfunc f(v any, c bool) { switch v.(type) { case int: if c { g() } } }\n"),
            (Language::Rust, "a.rs", "fn f(c: bool) { loop { while c { g(); } } }"),
            (Language::Python, "a.py", "def f(x, c):\n    match x:\n        case 0:\n            if c:\n                g()\n"),
            (Language::Ruby, "a.rb", "def f(x, c)\n  case x\n  in 0\n    if c then g end\n  end\nend\n"),
            (Language::Php, "a.php", "<?php\nfunction f($xs, $c) { foreach ($xs as $x) { do { g(); } while ($c); } }\n"),
            (Language::Bash, "a.sh", "f() {\n  case \"$x\" in\n    a) while true; do g; done ;;\n  esac\n}\n"),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let nesting: Vec<u32> = result
                .functions
                .iter()
                .map(|f| f.metrics.max_nesting)
                .collect();
            if nesting != [2] {
                failures.push(format!("{lang:?} {nesting:?}: {code}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The default branch is the one that matches each remaining value: no
    /// guard, and a pattern that cannot fail.
    #[test]
    fn test_default_branch_shapes() {
        let cases: &[(Language, &str, &str, u32)] = &[
            (Language::Python, "a.py", "def f(x):\n    match x:\n        case 0:\n            pass\n        case _, _:\n            pass\n", 3),
            (Language::Python, "a.py", "def f(x):\n    match x:\n        case 0:\n            pass\n        case rest:\n            pass\n", 2),
            (Language::Python, "a.py", "def f(x):\n    match x:\n        case 0:\n            pass\n        case Color.RED:\n            pass\n", 3),
            (Language::Python, "a.py", "def f(x, y):\n    match x:\n        case 0:\n            pass\n        case rest if y:\n            pass\n", 3),
            (Language::CSharp, "A.cs", "class A { int F(int x) { return x switch { 0 => 1, var rest => rest }; } }", 2),
            (Language::CSharp, "A.cs", "class A { int F((int, int) x) { return x switch { (0, 0) => 1, var (a, b) => a }; } }", 3),
            (Language::CSharp, "A.cs", "class A { int F(int x) { return x switch { _ when x > 0 => 1, _ => 0 }; } }", 2),
            (Language::Bash, "a.sh", "f() {\n  case \"$x\" in\n    a) g ;;\n    b|*) g ;;\n  esac\n}\n", 2),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code, expected) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let cyclomatic: Vec<u32> = result
                .functions
                .iter()
                .map(|f| f.metrics.cyclomatic)
                .collect();
            if cyclomatic != [*expected] {
                failures.push(format!(
                    "{lang:?} {cyclomatic:?}, expected {expected}: {code}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// An `else` without braces adds 1, and its body keeps its own score.
    /// A PHP jump level is a number: `break (2)` leaves two loops, and
    /// `continue 0x1` leaves one.
    #[test]
    fn test_bare_else_and_php_jump_levels() {
        let cases: &[(Language, &str, &str, u32)] = &[
            (Language::Java, "A.java", "class A { void f(boolean a, boolean b) { if (a) { g(); } else while (b) { g(); } } }", 4),
            (Language::Java, "A.java", "class A { void f(boolean a, boolean b) { while (a) { if (b) g(); else break; } } }", 4),
            (Language::CSharp, "A.cs", "class A { void F(bool a, bool b) { if (a) { G(); } else while (b) { G(); } } }", 4),
            (Language::CSharp, "A.cs", "class A { void F(bool a) { if (a) { G(); } else goto done; done: ; } }", 3),
            (Language::Php, "a.php", "<?php\nfunction f() { while (1) { while (1) { break (2); } } }\n", 4),
            (Language::Php, "a.php", "<?php\nfunction f() { while (1) { continue 0x1; } }\n", 1),
            (Language::Php, "a.php", "<?php\nfunction f() { while (1) { while (1) { continue 0b10; } } }\n", 4),
        ];
        let mut failures = Vec::new();
        for (lang, filename, code, expected) in cases {
            let result = parse_and_analyze(code.as_bytes(), *lang, filename);
            let cognitive: Vec<u32> = result
                .functions
                .iter()
                .map(|f| f.metrics.cognitive)
                .collect();
            if cognitive != [*expected] {
                failures.push(format!(
                    "{lang:?} {cognitive:?}, expected {expected}: {code}"
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The parentheses around a PHP jump level can be nested to any depth.
    #[test]
    fn test_php_jump_level_in_deeply_nested_parentheses() {
        use crate::parser::deep;
        let code = format!(
            "<?php\nfunction f() {{ while (1) {{ while (1) {{ break {}; }} }} }}\n",
            deep::nest("(", "2", ")")
        );
        let cognitive = deep::on_small_stack(move || {
            let result = parse_and_analyze(code.as_bytes(), Language::Php, "a.php");
            result.functions[0].metrics.cognitive
        });
        assert_eq!(cognitive, 4);
    }

    /// The walk keeps the nesting depth of each tree level. A tree deeper
    /// than the first 64 levels keeps the right depth.
    #[test]
    fn test_deep_nesting_keeps_its_depth() {
        let count = 70u32;
        let mut code = String::from("function f(x) {");
        for _ in 0..count {
            code.push_str(" if (x) {");
        }
        code.push_str(" g();");
        for _ in 0..count {
            code.push_str(" }");
        }
        code.push_str(" }");
        let result = parse_and_analyze(code.as_bytes(), Language::JavaScript, "a.js");
        let metrics = &result.functions[0].metrics;
        assert_eq!(metrics.max_nesting, count);
        assert_eq!(metrics.cognitive, (1..=count).sum::<u32>());
        assert_eq!(metrics.cyclomatic, count + 1);
    }

    fn assert_two_case_switch(code: &str, lang: Language, filename: &str) {
        let result = parse_and_analyze(code.as_bytes(), lang, filename);
        assert_eq!(result.functions.len(), 1, "{filename}: {code}");
        assert_eq!(
            result.functions[0].metrics.cyclomatic, 3,
            "{filename}: {code}"
        );
    }

    #[test]
    fn test_switch_cases_go() {
        for body in [
            "switch x { case 0: g() ; case 1, 2: g() ; default: g() }",
            "switch v.(type) { case int: g() ; case string: g() ; default: g() }",
            "select { case <-c: g() ; case c <- 1: g() ; default: g() }",
        ] {
            let code = format!("package p\nfunc f(x int, v any, c chan int) {{ {body} }}\n");
            assert_two_case_switch(&code, Language::Go, "a.go");
        }
    }

    #[test]
    fn test_switch_cases_rust() {
        // A `match` is exhaustive, so its last arm is the default.
        for body in [
            "match x { 0 => a(), 1 | 2 => b(), _ => c() }",
            "match x { 0 => a(), 1 => b(), n => c(n) }",
        ] {
            let code = format!("fn f(x: i32) {{ {body} }}\n");
            assert_two_case_switch(&code, Language::Rust, "a.rs");
        }
    }

    #[test]
    fn test_switch_cases_python() {
        assert_two_case_switch(
            "def f(x):\n    match x:\n        case 0:\n            pass\n        case 1 | 2:\n            pass\n        case _:\n            pass\n",
            Language::Python,
            "a.py",
        );
    }

    #[test]
    fn test_switch_cases_python_guarded_wildcard_is_a_case() {
        let code = "def f(x, y):\n    match x:\n        case 0:\n            pass\n        case _ if y:\n            pass\n";
        assert_two_case_switch(code, Language::Python, "a.py");
    }

    #[test]
    fn test_switch_cases_ecmascript() {
        let code = "function f(x) { switch (x) { case 0: a(); break; case 1: b(); break; default: c(); } }\n";
        for (lang, filename) in [
            (Language::TypeScript, "a.ts"),
            (Language::Tsx, "a.tsx"),
            (Language::JavaScript, "a.js"),
            (Language::Jsx, "a.jsx"),
        ] {
            assert_two_case_switch(code, lang, filename);
        }
    }

    #[test]
    fn test_switch_cases_java() {
        for body in [
            "switch (x) { case 0: a(); break; case 1: b(); break; default: c(); }",
            "switch (x) { case 0 -> a(); case 1, 2 -> b(); default -> c(); }",
            "int y = switch (x) { case 0 -> 1; case 1 -> 2; default -> 0; };",
        ] {
            let code = format!("class A {{ void f(int x) {{ {body} }} }}\n");
            assert_two_case_switch(&code, Language::Java, "A.java");
        }
    }

    #[test]
    fn test_switch_cases_csharp() {
        for body in [
            "switch (x) { case 0: A(); break; case int n when n > 2: B(); break; default: C(); break; }",
            "var y = x switch { 0 => 1, 1 => 2, _ => 0 };",
        ] {
            let code = format!("class A {{ void F(int x) {{ {body} }} }}\n");
            assert_two_case_switch(&code, Language::CSharp, "A.cs");
        }
    }

    #[test]
    fn test_switch_cases_c_and_cpp() {
        let code = "void f(int x) { switch (x) { case 0: a(); break; case 1: b(); break; default: c(); } }\n";
        assert_two_case_switch(code, Language::C, "a.c");
        assert_two_case_switch(code, Language::Cpp, "a.cpp");
    }

    #[test]
    fn test_switch_cases_ruby() {
        for body in [
            "case x\n  when 0 then a\n  when 1, 2 then b\n  else c\n  end",
            "case x\n  in 0 then a\n  in Integer then b\n  else c\n  end",
        ] {
            let code = format!("def f(x)\n  {body}\nend\n");
            assert_two_case_switch(&code, Language::Ruby, "a.rb");
        }
    }

    #[test]
    fn test_switch_cases_php() {
        for body in [
            "switch ($x) { case 0: a(); break; case 1: b(); break; default: c(); }",
            "$y = match($x) { 0 => 1, 1, 2 => 2, default => 0 };",
        ] {
            let code = format!("<?php\nfunction f($x) {{ {body} }}\n");
            assert_two_case_switch(&code, Language::Php, "a.php");
        }
    }

    #[test]
    fn test_switch_cases_bash() {
        assert_two_case_switch(
            "f() {\n  case \"$1\" in\n    a) echo 0 ;;\n    b|c) echo 1 ;;\n    *) echo 2 ;;\n  esac\n}\n",
            Language::Bash,
            "a.sh",
        );
    }

    // Nested-function complexity isolation tests.
    //
    // Regression coverage for the bug where `find_function_at_line` resolved
    // to the OUTERMOST enclosing function for any target line (so a nested
    // function's complexity was reported as its parent's), and the decision
    // counters walked into nested function bodies (so a parent's complexity
    // absorbed its children's). Every function must report only its own
    // decision points, not those of functions nested inside it. A closure
    // that has no row of its own is a part of the function around it.

    fn find_fn<'a>(result: &'a FileResult, name: &str) -> &'a FunctionResult {
        result
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| {
                panic!(
                    "function `{name}` not found in {:?}",
                    result.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
                )
            })
    }

    #[test]
    fn test_nested_function_complexity_typescript() {
        let code = br#"
function outer(x: number) {
  if (x > 0) {} if (x > 1) {} if (x > 2) {} if (x > 3) {} if (x > 4) {}
  function inner(y: number): number { return y + 1; }
  return inner(x);
}
"#;
        let result = parse_and_analyze(code, Language::TypeScript, "test.ts");
        assert_eq!(result.functions.len(), 2);

        let outer = find_fn(&result, "outer");
        let inner = find_fn(&result, "inner");

        // outer: 1 (baseline) + 5 (its own ifs) = 6; inner's body must not
        // contribute since inner is a separate, nested function.
        assert_eq!(
            outer.metrics.cyclomatic, 6,
            "outer must count only its own 5 ifs"
        );
        // inner has no decision points of its own: baseline only.
        assert_eq!(
            inner.metrics.cyclomatic, 1,
            "inner must not inherit outer's complexity"
        );
    }

    #[test]
    fn test_nested_function_complexity_rust() {
        let code = br#"
fn outer(x: i32) {
    if x > 0 {} if x > 1 {} if x > 2 {} if x > 3 {} if x > 4 {}
    fn inner(y: i32) -> i32 { y + 1 }
    inner(x);
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 2);

        let outer = find_fn(&result, "outer");
        let inner = find_fn(&result, "inner");

        assert_eq!(
            outer.metrics.cyclomatic, 6,
            "outer must count only its own 5 ifs"
        );
        assert_eq!(
            inner.metrics.cyclomatic, 1,
            "inner must not inherit outer's complexity"
        );
    }

    #[test]
    fn test_nested_function_complexity_python() {
        let code = br#"
def outer(x):
    if x > 0: pass
    if x > 1: pass
    if x > 2: pass
    if x > 3: pass
    if x > 4: pass
    def inner(y):
        return y + 1
    return inner(x)
"#;
        let result = parse_and_analyze(code, Language::Python, "test.py");
        assert_eq!(result.functions.len(), 2);

        let outer = find_fn(&result, "outer");
        let inner = find_fn(&result, "inner");

        assert_eq!(
            outer.metrics.cyclomatic, 6,
            "outer must count only its own 5 ifs"
        );
        assert_eq!(
            inner.metrics.cyclomatic, 1,
            "inner must not inherit outer's complexity"
        );
    }

    #[test]
    fn test_nested_function_complexity_go() {
        let code = br#"
package main

func outer(x int) int {
	if x > 0 {
	}
	if x > 1 {
	}
	if x > 2 {
	}
	if x > 3 {
	}
	if x > 4 {
	}
	inner := func(y int) int {
		if y > 0 {
		}
		return y + 1
	}
	return inner(x)
}
"#;
        let result = parse_and_analyze(code, Language::Go, "test.go");

        let outer = find_fn(&result, "outer");
        // The baseline, outer's 5 ifs, and the `if y > 0` of the func literal.
        // A func literal has no entry of its own, thus it is a part of outer.
        assert_eq!(
            outer.metrics.cyclomatic, 7,
            "the func literal's decision point must be in one function"
        );
    }

    #[test]
    fn test_nested_function_complexity_js_closure_callback() {
        // A JS closure/callback case: the outer function's cyclomatic must
        // exclude the arrow callback's decision points, and the arrow (also
        // extracted as its own function since it matches the JS function
        // node types) must report only its own.
        let code = br#"
function outer(items, flag) {
  if (flag) {} if (items.length > 0) {}
  return items.map(x => { if (x) {} return x; });
}
"#;
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        let outer = find_fn(&result, "outer");
        // baseline 1 + its own 2 ifs = 3 (the arrow's if must not count here)
        assert_eq!(
            outer.metrics.cyclomatic, 3,
            "outer must not absorb the callback arrow's decision points"
        );

        // The arrow function is extracted separately and must report only
        // its own single `if`. It has no binding, so it is anonymous rather
        // than named after its parameter.
        let arrow = result
            .functions
            .iter()
            .find(|f| f.name.starts_with("<anonymous>:"))
            .expect("arrow callback should be extracted as its own function");
        assert_eq!(
            arrow.metrics.cyclomatic, 2,
            "arrow callback must count only its own if, not outer's"
        );
    }

    #[test]
    fn test_flat_function_complexity_unchanged_after_nested_fix() {
        // Regression: a flat function (no nested functions) with N branches
        // must still report cyclomatic N+1, exactly as before the fix.
        let code = br#"
fn flat(x: i32) -> i32 {
    if x > 0 {} if x > 1 {} if x > 2 {} if x > 3 {} if x > 4 {}
    x
}
"#;
        let result = parse_and_analyze(code, Language::Rust, "test.rs");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(result.functions[0].metrics.cyclomatic, 6);
    }

    // Regression coverage from code review (over-correction + resolution-by-line bugs).

    #[test]
    fn test_ruby_each_do_block_counts_toward_enclosing_method() {
        // `do...end` blocks passed to iterators (each, map, etc.) are ordinary
        // call blocks, not anonymous function definitions -- unlike Rust
        // closures or JS arrows, they do not introduce a new function scope.
        // Control flow inside them is control flow of the enclosing method.
        let code = br#"
def process(items)
  items.each do |item|
    if item.valid?
      save(item)
    end
  end
end
"#;
        let result = parse_and_analyze(code, Language::Ruby, "test.rb");
        assert_eq!(result.functions.len(), 1);
        let process = &result.functions[0];
        assert_eq!(
            process.metrics.cyclomatic, 2,
            "if inside .each do...end block must count toward the enclosing method"
        );
        assert!(
            process.metrics.cognitive >= 1,
            "cognitive complexity must reflect the if inside the block"
        );
        assert!(
            process.metrics.max_nesting >= 1,
            "max_nesting must reflect the if inside the block"
        );
    }

    #[test]
    fn test_ruby_curly_brace_block_counts_toward_enclosing_method() {
        // Same as the do...end case, but for `{ ... }` block syntax.
        let code = br#"
def process(items)
  items.each { |item| if item.valid? then save(item) end }
end
"#;
        let result = parse_and_analyze(code, Language::Ruby, "test.rb");
        assert_eq!(result.functions.len(), 1);
        assert_eq!(
            result.functions[0].metrics.cyclomatic, 2,
            "if inside a {{ }} block must count toward the enclosing method"
        );
    }

    #[test]
    fn test_two_functions_sharing_start_line_resolve_independently() {
        // Common in minified/generated code: multiple function declarations
        // on a single line. Resolving by start line alone is ambiguous;
        // resolution must use the extracted node's own byte range so each
        // function gets its own complexity.
        let code = b"function a() {} function b(x) { if (x) {} }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 2);

        let a = find_fn(&result, "a");
        let b = find_fn(&result, "b");
        assert_eq!(a.metrics.cyclomatic, 1, "a has no branches of its own");
        assert_eq!(
            b.metrics.cyclomatic, 2,
            "b's own if must not resolve to a just because they share a start line"
        );
    }

    #[test]
    fn test_nested_function_sharing_outer_start_line_resolves_to_itself() {
        // A nested function whose declaration starts on the exact same line
        // as its enclosing method (common when code is on one line) must
        // still resolve to itself, not the enclosing method.
        let code = b"class C { m() { function inner(x) { if (x) {} } return 1; } }";
        let result = parse_and_analyze(code, Language::JavaScript, "test.js");
        assert_eq!(result.functions.len(), 2);

        let m = find_fn(&result, "m");
        let inner = find_fn(&result, "inner");
        assert_eq!(
            inner.metrics.cyclomatic, 2,
            "inner's own if must resolve to inner, not m, even though they share a start line"
        );
        assert_eq!(
            m.metrics.cyclomatic, 1,
            "m has no branches of its own (inner's if must not leak into m either)"
        );
    }

    // --- Issue #495: arrow functions must not be dropped -------------------

    /// Every JS-family language and a file extension for each.
    const JS_FAMILY: &[(Language, &str)] = &[
        (Language::JavaScript, "js"),
        (Language::TypeScript, "ts"),
        (Language::Tsx, "tsx"),
        (Language::Jsx, "jsx"),
    ];

    #[test]
    fn test_arrow_functions_are_counted_in_every_shape() {
        // The reproduction table from issue #495: each of these declares one
        // function with one `if`, so each must report cognitive 1 -- and the
        // single-unparenthesised-parameter form must not be named after its
        // own parameter.
        let cases: &[(&str, &str)] = &[
            ("const f = a => { if (a) {} return a; };", "f"),
            ("const f = (a) => { if (a) {} return a; };", "f"),
            ("const f = () => { if (globalThis) {} return 1; };", "f"),
            ("const f = ({ a }) => { if (a) {} return a; };", "f"),
        ];

        for (lang, ext) in JS_FAMILY {
            for (code, expected_name) in cases {
                let result = parse_and_analyze(code.as_bytes(), *lang, &format!("t.{ext}"));
                assert_eq!(
                    result.functions.len(),
                    1,
                    "{lang:?}: {code:?} -> {:?}",
                    result.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
                );
                assert_eq!(
                    result.functions[0].name, *expected_name,
                    "{lang:?}: {code:?}"
                );
                assert_eq!(result.total_cognitive, 1, "{lang:?}: {code:?}");
            }
        }

        // A destructuring parameter binds no single name, so the arrow is
        // anonymous -- but its complexity is still reported.
        let typed = "const f = (a: number) => { if (a) {} return a; };";
        for (lang, ext) in [(Language::TypeScript, "ts"), (Language::Tsx, "tsx")] {
            let result = parse_and_analyze(typed.as_bytes(), lang, &format!("t.{ext}"));
            assert_eq!(result.functions.len(), 1, "{lang:?}");
            assert_eq!(result.functions[0].name, "f", "{lang:?}");
            assert_eq!(result.total_cognitive, 1, "{lang:?}");
        }
    }

    #[test]
    fn test_arrow_callback_complexity_is_attributed_to_the_arrow() {
        // Both callback forms from the issue: `outer` keeps its own
        // complexity and the callback reports its own, in both cases.
        for code in [
            "export function outer(xs) { return xs.map(x => { if (x) {} return x; }); }",
            "export function outer(xs) { return xs.map((x) => { if (x) {} return x; }); }",
        ] {
            for (lang, ext) in JS_FAMILY {
                let result = parse_and_analyze(code.as_bytes(), *lang, &format!("t.{ext}"));
                assert_eq!(result.functions.len(), 2, "{lang:?}: {code:?}");
                assert_eq!(find_fn(&result, "outer").metrics.cognitive, 0, "{lang:?}");
                let callback = result
                    .functions
                    .iter()
                    .find(|f| f.name.starts_with("<anonymous>:"))
                    .unwrap_or_else(|| panic!("{lang:?}: no anonymous callback in {code:?}"));
                // 1 for the `if`, and 1 because the callback is in `outer`.
                assert_eq!(callback.metrics.cognitive, 2, "{lang:?}: {code:?}");
            }
        }
    }

    #[test]
    fn test_file_with_four_functions_reports_four() {
        // The issue's summary case: an arrow, a declaration, a class method
        // and a default export.
        let code = br#"
const named = (a) => { if (a) {} return a; };
function plain(a) { if (a) {} return a; }
class K { m(a) { if (a) {} return a; } }
export default function anon(a) { if (a) {} return a; }
"#;
        let result = parse_and_analyze(code, Language::TypeScript, "t.ts");
        assert_eq!(
            result.functions.len(),
            4,
            "got {:?}",
            result.functions.iter().map(|f| &f.name).collect::<Vec<_>>()
        );
        assert_eq!(result.total_cognitive, 4);
        for name in ["named", "plain", "m", "anon"] {
            assert_eq!(find_fn(&result, name).metrics.cognitive, 1, "{name}");
        }
    }

    #[test]
    fn test_curried_arrow_does_not_absorb_the_inner_arrow() {
        // The outer arrow's body *is* the inner arrow, so the walkers must
        // treat it as a nested scope boundary rather than as their own root.
        let code = b"const c = a => b => { if (a) { if (b) {} } return a; };";
        for (lang, ext) in JS_FAMILY {
            let result = parse_and_analyze(code, *lang, &format!("t.{ext}"));
            assert_eq!(result.functions.len(), 2, "{lang:?}");

            let outer = find_fn(&result, "c");
            assert_eq!(outer.metrics.cyclomatic, 1, "{lang:?}: outer cyclomatic");
            assert_eq!(outer.metrics.cognitive, 0, "{lang:?}: outer cognitive");
            assert_eq!(outer.metrics.max_nesting, 0, "{lang:?}: outer nesting");

            let inner = result
                .functions
                .iter()
                .find(|f| f.name.starts_with("<anonymous>:"))
                .expect("inner arrow should be extracted");
            assert_eq!(inner.metrics.cyclomatic, 3, "{lang:?}: inner cyclomatic");
            // The inner arrow is in the outer arrow: 2 for `if (a)`, and 3
            // for `if (b)`.
            assert_eq!(inner.metrics.cognitive, 5, "{lang:?}: inner cognitive");
            assert_eq!(inner.metrics.max_nesting, 2, "{lang:?}: inner nesting");
        }
    }

    #[test]
    fn test_function_expression_complexity_is_reported() {
        for (lang, ext) in JS_FAMILY {
            let result = parse_and_analyze(
                b"const f = function (a) { if (a) {} return a; };",
                *lang,
                &format!("t.{ext}"),
            );
            assert_eq!(result.functions.len(), 1, "{lang:?}");
            assert_eq!(result.functions[0].name, "f", "{lang:?}");
            assert_eq!(result.total_cognitive, 1, "{lang:?}");
        }
    }
}

#[cfg(test)]
mod symbol_tests {
    use super::*;
    use crate::index::extract::extract_file;
    use std::path::Path;

    #[test]
    fn test_complexity_of_an_index_symbol_in_each_language() {
        let sources: [(Language, &str, &str, &str); 14] = [
            (Language::Rust, "t.rs", "fn f(a: bool) { if a {} }", "f"),
            (
                Language::Go,
                "t.go",
                "package p\nfunc f(a bool) { if a {} }",
                "f",
            ),
            (
                Language::Python,
                "t.py",
                "def f(a):\n    if a:\n        pass\n",
                "f",
            ),
            (
                Language::TypeScript,
                "t.ts",
                "function f(a) { if (a) {} }",
                "f",
            ),
            (Language::Tsx, "t.tsx", "function f(a) { if (a) {} }", "f"),
            (
                Language::JavaScript,
                "t.js",
                "function f(a) { if (a) {} }",
                "f",
            ),
            (Language::Jsx, "t.jsx", "function f(a) { if (a) {} }", "f"),
            (
                Language::Java,
                "T.java",
                "class T { void f(boolean a) { if (a) {} } }",
                "f",
            ),
            (
                Language::CSharp,
                "T.cs",
                "class T { void f(bool a) { if (a) {} } }",
                "f",
            ),
            (Language::C, "t.c", "void f(int a) { if (a) {} }", "f"),
            (Language::Cpp, "t.cpp", "void f(int a) { if (a) {} }", "f"),
            (
                Language::Ruby,
                "t.rb",
                "def f(a)\n  if a\n  end\nend\n",
                "f",
            ),
            (
                Language::Php,
                "t.php",
                "<?php function f($a) { if ($a) {} }",
                "f",
            ),
            (
                Language::Bash,
                "t.sh",
                "f() {\n  if true; then\n    :\n  fi\n}\n",
                "f",
            ),
        ];
        for (language, name, source, function) in sources {
            let parsed =
                crate::index::headers::parse(Path::new(name), language, source.as_bytes()).unwrap();
            let facts = extract_file(&parsed, name);
            let symbol = facts
                .symbols
                .iter()
                .find(|symbol| symbol.name == function)
                .unwrap_or_else(|| panic!("{language:?}: no symbol"));

            let metrics = analyze_symbol_complexity(symbol, &parsed);

            assert_eq!(metrics.cyclomatic, 2, "{language:?}");
        }
    }

    #[test]
    #[ignore = "timing: run in release"]
    fn timing_many_symbols_in_one_file_are_measured_in_linear_time() {
        crate::index::timing::assert_scales_linearly("symbols", 40_000, |size| {
            let source: String = (0..size)
                .map(|index| format!("function f{index}(x) {{ if (x) {{ g(); }} }}\n"))
                .collect();
            let result = crate::index::headers::parse(
                Path::new("a.js"),
                Language::JavaScript,
                source.as_bytes(),
            )
            .unwrap();
            let facts = extract_file(&result, "a.js");
            let started = crate::index::timing::Stopwatch::start();
            let metrics = analyze_symbols_complexity(&facts.symbols, &result);
            let elapsed = started.elapsed();
            assert!(metrics.iter().all(|metrics| metrics.cyclomatic == 2));
            elapsed
        });
    }

    #[test]
    fn test_symbols_get_the_metrics_of_one_symbol() {
        let name = "t.js";
        let source = "function a() {} function b(x) { if (x) {} }\nconst c = (y) => y && g();\n";
        let parsed =
            crate::index::headers::parse(Path::new(name), Language::JavaScript, source.as_bytes())
                .unwrap();
        let facts = extract_file(&parsed, name);
        let each: Vec<(u32, u32, u32)> = facts
            .symbols
            .iter()
            .map(|symbol| analyze_symbol_complexity(symbol, &parsed))
            .map(|metrics| (metrics.cyclomatic, metrics.cognitive, metrics.max_nesting))
            .collect();
        let all: Vec<(u32, u32, u32)> = analyze_symbols_complexity(&facts.symbols, &parsed)
            .iter()
            .map(|metrics| (metrics.cyclomatic, metrics.cognitive, metrics.max_nesting))
            .collect();
        assert_eq!(all, each);
    }

    #[test]
    fn test_two_functions_on_one_line_get_their_own_complexity() {
        let name = "t.js";
        let source = "function a() {} function b(x) { if (x) {} }\n";
        let parsed =
            crate::index::headers::parse(Path::new(name), Language::JavaScript, source.as_bytes())
                .unwrap();
        let facts = extract_file(&parsed, name);
        let cyclomatic = |function: &str| {
            let symbol = facts.symbols.iter().find(|s| s.name == function).unwrap();
            analyze_symbol_complexity(symbol, &parsed).cyclomatic
        };

        assert_eq!(cyclomatic("a"), 1);
        assert_eq!(cyclomatic("b"), 2);
    }
}

/// The rules of `docs/COMPLEXITY.md`, with one case for each language.
#[cfg(test)]
mod rule_tests {
    use super::*;

    /// Each function of the file as `name cyclomatic/cognitive/nesting`.
    fn rows(file: &str, code: &str) -> Vec<String> {
        analyze_parse_result(&parse(file, code))
            .functions
            .iter()
            .map(|function| {
                let metrics = &function.metrics;
                format!(
                    "{} {}/{}/{}",
                    function.name, metrics.cyclomatic, metrics.cognitive, metrics.max_nesting
                )
            })
            .collect()
    }

    fn parse(file: &str, code: &str) -> ParseResult {
        let path = Path::new(file);
        let language = Language::detect(path).unwrap();
        let parsed = Parser::new()
            .parse(code.as_bytes(), language, path)
            .unwrap();
        assert!(!parsed.root_node().has_error(), "{file}: {code}");
        parsed
    }

    fn assert_rows(cases: &[(&str, &str, &[&str])]) {
        for (file, code, expected) in cases {
            assert_eq!(&rows(file, code), expected, "{file}: {code}");
        }
    }

    #[test]
    fn test_the_constructs_of_the_paper_in_the_ecmascript_family() {
        let cases = [
            ("ternary", "function f(a) { return a ? 1 : 0; }", 1),
            (
                "switch",
                "function f(a) { switch (a) { case 1: return 1; case 2: return 2; case 3: return 3; case 4: return 4; default: return 0; } }",
                1,
            ),
            (
                "else if",
                "function f(a) { if (a > 2) { return 1; } else if (a > 1) { return 2; } else { return 3; } }",
                3,
            ),
            ("operator run", "function f(a, b, c) { if (a && b && c) { return 1; } return 0; }", 2),
            (
                "try",
                "function f(run) { try { run(); } catch { return 1; } finally { run(); } return 0; }",
                1,
            ),
            ("continue", "function f(xs) { for (const x of xs) { continue; } return 0; }", 1),
            (
                "nested function",
                "function outer(a) { function inner() { if (a) { return 1; } return 0; } return inner(); }",
                2,
            ),
            ("recursion", "function f(n) { return f(n); }", 1),
        ];
        for extension in ["js", "ts", "tsx", "jsx"] {
            for (name, code, expected) in cases {
                let result = analyze_parse_result(&parse(&format!("a.{extension}"), code));
                assert_eq!(result.total_cognitive, expected, "{extension}: {name}");
            }
        }
    }

    #[test]
    fn test_a_nested_function_raises_the_nesting_level() {
        // An `if` in a function in a function: 1, and 1 for the nesting.
        assert_rows(&[
            (
                "a.py",
                "def outer(a):\n    x = 1\n    def inner():\n        if a: g()\n    return inner()\n",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.rs",
                "fn outer(a: bool) { fn inner(a: bool) { if a { g(); } } inner(a); }",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.js",
                "function outer(a) { function inner() { if (a) { g(); } } return inner(); }",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.ts",
                "class C { m(a: boolean) { return () => { if (a) { g(); } }; } }",
                &["m 1/0/0", "<anonymous>:1 2/2/1"],
            ),
            (
                "A.cs",
                "class A { int Outer(int a) { int Inner(int b) { if (b > 1) { G(); } return b; } return Inner(a); } }",
                &["Outer 1/0/0", "Inner 2/2/1"],
            ),
            (
                "a.php",
                "<?php\nfunction outer($a) { function inner($a) { if ($a) { g(); } } return inner($a); }\n",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.rb",
                "def outer(a)\n  def inner(a)\n    g if a\n  end\nend\n",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.sh",
                "outer() {\n  inner() {\n    if [ -n \"$1\" ]; then g; fi\n  }\n  inner \"$1\"\n}\n",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            // A class in a function has methods in a function.
            (
                "A.java",
                "class A { void outer(boolean a) { new Object() { void inner() { if (a) { g(); } } }; } }",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            (
                "a.cpp",
                "void outer(bool a) { struct S { void inner(bool a) { if (a) { g(); } } }; }",
                &["outer 1/0/0", "inner 2/2/1"],
            ),
            // The place of the function gives the level.
            (
                "b.js",
                "function outer(a) { if (a) { function inner() { if (a) { g(); } } } }",
                &["outer 2/1/1", "inner 2/3/1"],
            ),
        ]);
    }

    #[test]
    fn test_a_closure_is_a_part_of_the_function_that_contains_it() {
        // The closure has no row. Its `if` is one level deeper.
        assert_rows(&[
            (
                "a.go",
                "package p\nfunc Outer() func(int) {\n\treturn func(x int) {\n\t\tif x > 1 {\n\t\t\tg()\n\t\t}\n\t}\n}\n",
                &["Outer 2/2/2"],
            ),
            (
                "a.rs",
                "fn outer() { let f = |x: i32| { if x > 1 { g(); } }; f(1); }",
                &["outer 2/2/2"],
            ),
            (
                "a.py",
                "def outer():\n    return lambda x: 1 if x else 2\n",
                &["outer 2/2/2"],
            ),
            (
                "A.java",
                "class A { Runnable outer(int x) { return () -> { if (x > 1) { g(); } }; } }",
                &["outer 2/2/2"],
            ),
            (
                "a.cpp",
                "void outer(int x) { auto f = [&] { if (x) { g(); } }; f(); }",
                &["outer 2/2/2"],
            ),
            (
                "A.cs",
                "class A { void Outer(int x) { Action f = () => { if (x > 1) { G(); } }; } }",
                &["Outer 2/2/2"],
            ),
            (
                "B.cs",
                "class A { void Outer(int x) { Action f = delegate { if (x > 1) { G(); } }; } }",
                &["Outer 2/2/2"],
            ),
            (
                "a.rb",
                "def outer(x)\n  f = -> { g if x }\n  f.call\nend\n",
                &["outer 2/2/2"],
            ),
            (
                "b.rb",
                "def outer(x)\n  f = lambda { g if x }\n  f.call\nend\n",
                &["outer 2/2/2"],
            ),
            (
                "a.php",
                "<?php\nfunction outer($x) { return function() use ($x) { if ($x) { g(); } }; }\n",
                &["outer 2/2/2"],
            ),
            (
                "b.php",
                "<?php\nfunction outer($x) { return fn() => $x ? 1 : 2; }\n",
                &["outer 2/2/2"],
            ),
            // A Ruby block is a part of the statement that has it.
            (
                "c.rb",
                "def outer(xs)\n  xs.each { |x| g if x }\nend\n",
                &["outer 2/1/1"],
            ),
        ]);
    }

    #[test]
    fn test_a_closure_outside_a_function_has_a_row() {
        assert_rows(&[
            (
                "a.go",
                "package p\nvar f = func(x int) {\n\tif x > 1 {\n\t\tg()\n\t}\n}\n",
                &["<anonymous>:2 2/1/1"],
            ),
            (
                "a.rs",
                "static F: fn(i32) = |x| { if x > 1 { g(); } };\n",
                &["<anonymous>:1 2/1/1"],
            ),
            (
                "a.py",
                "f = lambda x: 1 if x else 2\n",
                &["<anonymous>:1 2/1/1"],
            ),
            (
                "A.java",
                "class A { Runnable f = () -> { if (B) { g(); } }; }",
                &["<anonymous>:1 2/1/1"],
            ),
            (
                "a.cpp",
                "auto f = [](int x) { if (x) { g(); } };",
                &["<anonymous>:1 2/1/1"],
            ),
            (
                "A.cs",
                "class A { Action f = () => { if (B) { G(); } }; }",
                &["<anonymous>:1 2/1/1"],
            ),
            ("a.rb", "f = ->(x) { g if x }\n", &["<anonymous>:1 2/1/1"]),
            (
                "a.php",
                "<?php\n$f = function($x) { if ($x) { g(); } };\n",
                &["<anonymous>:2 2/1/1"],
            ),
        ]);
    }

    #[test]
    fn test_each_named_member_has_a_row() {
        assert_rows(&[
            (
                "A.cs",
                "class A {\n  int size;\n  int Size { get { if (size > 1) { return 1; } return size; } set { if (value > 1) { size = value; } } }\n  int Short => size > 1 ? 1 : 2;\n  int Body { get => size > 1 ? 1 : 2; }\n  int this[int i] { get { return i > 1 ? 1 : 2; } }\n  ~A() { if (size > 1) { G(); } }\n  public static A operator +(A a, A b) { return a == b ? a : b; }\n  public static implicit operator int(A a) { return a == null ? 1 : 2; }\n}\n",
                &[
                    "Size.get 2/1/1",
                    "Size.set 2/1/1",
                    "Short.get 2/1/1",
                    "Body.get 2/1/1",
                    "this[].get 2/1/1",
                    "~A 2/1/1",
                    "operator + 2/1/1",
                    "operator int 2/1/1",
                ],
            ),
            (
                "P.java",
                "record P(int x) { P { if (x < 0) { throw new IllegalArgumentException(); } } }",
                &["P 2/1/1"],
            ),
            (
                "a.php",
                "<?php\nclass A { public int $size { get { return $this->size > 1 ? 1 : 2; } set(int $v) { if ($v) { $this->size = $v; } } } }\n",
                &["size.get 2/1/1", "size.set 2/1/1"],
            ),
            (
                "a.cpp",
                "struct A { ~A() { if (x) { g(); } } A operator+(A b) { return x ? b : *this; } int x; };",
                &["~A 2/1/1", "operator+ 2/1/1"],
            ),
        ]);
    }

    #[test]
    fn test_the_compensating_usages_of_the_paper() {
        assert_rows(&[
            // A decorator contains only a function and a `return`.
            (
                "a.py",
                "def a_decorator(a, b):\n    def inner(func):\n        if a: print(b)\n        func()\n    return inner\n",
                &["a_decorator 1/0/0", "inner 2/1/1"],
            ),
            (
                "b.py",
                "def not_a_decorator(a, b):\n    my_var = a*b\n    def inner(func):\n        if a: print(b)\n        func()\n    return inner\n",
                &["not_a_decorator 1/0/0", "inner 2/2/1"],
            ),
            (
                "c.py",
                "def decorator_generator(a):\n    def generator(func):\n        def decorator(func):\n            if a: print(1)\n            return func()\n        return decorator\n    return generator\n",
                &[
                    "decorator_generator 1/0/0",
                    "generator 1/0/0",
                    "decorator 2/1/1",
                ],
            ),
            // A function that only declares is a namespace.
            (
                "a.js",
                "function ns() { this.x = 1; ns.f = function (a) { if (a) { g(); } }; }",
                &["ns 1/0/0", "f 2/1/1"],
            ),
            (
                "b.js",
                "function ns() { var f = function (a) { if (a) { g(); } }; g(f); }",
                &["ns 1/0/0", "f 2/2/1"],
            ),
            (
                "c.js",
                "function ns(b) { var c = b ? 1 : 2; var f = function (a) { if (a) { g(); } }; }",
                &["ns 2/1/1", "f 2/2/1"],
            ),
        ]);
    }

    #[test]
    fn test_a_function_that_calls_itself_has_one_more_cognitive_point() {
        assert_rows(&[
            (
                "a.go",
                "package p\nfunc f(n int) int { return f(n) + f(n) }\ntype S struct{}\nfunc (s S) m() { s.m() }\n",
                &["f 1/1/0", "m 1/1/0"],
            ),
            (
                "a.rs",
                "fn f(n: u8) -> u8 { f(n) }\nstruct S;\nimpl S { fn m(&self) { self.m(); } fn n() { Self::n(); } }\n",
                &["f 1/1/0", "m 1/1/0", "n 1/1/0"],
            ),
            (
                "a.py",
                "def f(n):\n    return f(n)\nclass C:\n    def m(self):\n        self.m()\n",
                &["f 1/1/0", "m 1/1/0"],
            ),
            (
                "a.js",
                "function f(n) { return f(n); }\nconst h = (n) => h(n);\nclass C { m() { this.m(); } }\n",
                &["f 1/1/0", "h 1/1/0", "m 1/1/0"],
            ),
            (
                "a.ts",
                "function f(n: number): number { return f(n); }\nclass C { m(): void { this.m(); } }\n",
                &["f 1/1/0", "m 1/1/0"],
            ),
            (
                "a.tsx",
                "function f(n: number): number { return f(n); }\n",
                &["f 1/1/0"],
            ),
            ("a.jsx", "function f(n) { return f(n); }\n", &["f 1/1/0"]),
            (
                "A.java",
                "class A { int f(int n) { return f(n); } void m() { this.m(); } static void s() { A.s(); } }",
                &["f 1/1/0", "m 1/1/0", "s 1/1/0"],
            ),
            ("a.c", "int f(int n) { return f(n); }\n", &["f 1/1/0"]),
            (
                "a.cpp",
                "int f(int n) { return f(n); }\nstruct S { void m() { this->m(); } };\n",
                &["f 1/1/0", "m 1/1/0"],
            ),
            (
                "b.cpp",
                "void f() { ::f(); }\nnamespace n { void k() { ::n::k(); } }\n",
                &["f 1/1/0", "k 1/1/0"],
            ),
            (
                "A.cs",
                "class A { int F(int n) { return F(n); } void M() { this.M(); } }",
                &["F 1/1/0", "M 1/1/0"],
            ),
            (
                "a.rb",
                "class A\n  def f(n)\n    f(n)\n  end\n  def m\n    self.m\n  end\nend\n",
                &["f 1/1/0", "m 1/1/0"],
            ),
            (
                "a.php",
                "<?php\nfunction f($n) { return f($n); }\nclass A { function m() { $this->m(); } static function s() { self::s(); } }\n",
                &["f 1/1/0", "m 1/1/0", "s 1/1/0"],
            ),
            ("a.sh", "f() {\n  f \"$1\"\n}\n", &["f 1/1/0"]),
            // The call can be in a closure or in a nested function.
            (
                "b.js",
                "function f(xs) { return xs.map((x) => f(x)); }\n",
                &["f 1/1/0", "<anonymous>:1 1/0/0"],
            ),
        ]);
    }

    #[test]
    fn test_a_call_of_a_different_function_with_the_name_is_not_a_recursion() {
        assert_rows(&[
            // The receiver is a different object, or its type is not known.
            (
                "a.go",
                "package p\ntype S struct{ next T }\ntype T struct{}\nfunc (s S) m() { s.next.m() }\nfunc (t T) m() {}\n",
                &["m 1/0/0", "m 1/0/0"],
            ),
            (
                "a.rs",
                "struct S { b: Vec<u8> }\nimpl S { fn len(&self) -> usize { self.b.len() } }\n",
                &["len 1/0/0"],
            ),
            (
                "a.py",
                "class C(B):\n    def m(self):\n        super().m()\n",
                &["m 1/0/0"],
            ),
            (
                "a.js",
                "function f(f) { return f(1); }\nclass C extends B { m() { super.m(); } n(o) { o.n(); } }\n",
                &["f 1/0/0", "m 1/0/0", "n 1/0/0"],
            ),
            (
                "A.java",
                "class A { void f(int n) { f(\"x\", 1); } void f(String s, int n) { } void m() { super.m(); } }",
                &["f 1/0/0", "f 1/0/0", "m 1/0/0"],
            ),
            (
                "A.cs",
                "class A : B { void M() { base.M(); } void N(A other) { x.N(); } }",
                &["M 1/0/0", "N 1/0/0"],
            ),
            (
                "a.rb",
                "class A < B\n  def m\n    super\n  end\n  def n(o)\n    o.n\n  end\nend\n",
                &["m 1/0/0", "n 1/0/0"],
            ),
            (
                "a.php",
                "<?php\nclass A extends B { function m() { parent::m(); } function n($o) { $o->n(); } }\n",
                &["m 1/0/0", "n 1/0/0"],
            ),
            // An import, a declaration, or a path gives a different function.
            (
                "a.cpp",
                "struct F { int fd; void close() { ::close(fd); } };\nstruct P { int a; void swap(P& o) { using std::swap; swap(a, o.a); } };\nnamespace n { void g() { ::g(); } }\nstruct Q { void go() { ::m::go(); } };\nnamespace w { struct E { void m() { if (a) { using ::m; m(); } } }; }\n",
                &["close 1/0/0", "swap 1/0/0", "g 1/0/0", "go 1/0/0", "m 2/1/1"],
            ),
            (
                "a.py",
                "from app.cli import main\ndef main():\n    from app.cli import main\n    return main()\ndef m7():\n    import m7\n    return m7()\ndef m6():\n    from a import b as m6\n    return m6()\n",
                &["main 1/0/0", "m7 1/0/0", "m6 1/0/0"],
            ),
            (
                "a.rs",
                "fn main2() { use other::main2; main2(); }\nfn main3() { use other::x as main3; main3(); }\n",
                &["main2 1/0/0", "main3 1/0/0"],
            ),
            (
                "a.js",
                "function main4() { const { main4 } = require('x'); main4(); }\nasync function main5() { const { main5 } = await import('x'); main5(); }\n",
                &["main4 1/0/0", "main5 1/0/0"],
            ),
            // The name in a comment, in a string, or as a value.
            (
                "a.c",
                "void *f(void) { /* f() */ g(\"f()\"); return f; }\n",
                &["f 1/0/0"],
            ),
            ("a.sh", "f() {\n  echo f # f\n}\n", &["f 1/0/0"]),
        ]);
    }

    #[test]
    fn test_the_decision_points_of_each_language() {
        assert_rows(&[
            (
                "a.cpp",
                "void f(std::vector<int> v) { for (int x : v) { if (x) { g(); } } }",
                &["f 3/3/2"],
            ),
            (
                "a.rb",
                "def f(a, b)\n  return 1 if a\n  return 2 unless b\n  a += 1 while a < 3\n  b += 1 until b > 3\n  x = foo rescue nil\nend\n",
                &["f 6/5/1"],
            ),
            ("b.rb", "def f(a, b)\n  if a && b || a\n    g\n  end\nend\n", &["f 4/3/1"]),
            ("c.rb", "def f(a, b)\n  if a and b or a\n    g\n  end\nend\n", &["f 4/3/1"]),
            ("a.py", "def f(a, b, c):\n    if a and b or c:\n        g()\n", &["f 4/3/1"]),
            (
                "b.py",
                "def f(xs):\n    return [x for x in xs if x if x > 1]\n",
                &["f 4/0/0"],
            ),
            (
                "c.py",
                "def f(x):\n    match x:\n        case 1 if x: g()\n        case _: h()\n",
                &["f 2/1/1"],
            ),
            (
                "a.sh",
                "f() {\n  for ((i=0;i<3;i++)); do\n    if [ -n \"$i\" ]; then g; fi\n  done\n}\n",
                &["f 3/3/2"],
            ),
            ("b.sh", "f() {\n  a && b || c\n}\n", &["f 3/0/0"]),
            (
                "a.rs",
                "fn f(x: Option<u8>, b: bool) { if let Some(y) = x && b && y > 1 { g(); } }",
                &["f 4/2/1"],
            ),
            ("a.php", "<?php\nfunction f($a) { if ($a and $a or $a) { g(); } }\n", &["f 4/3/1"]),
            ("a.go", "package p\nfunc f(a bool) { for a { if a && a { g() } } }\n", &["f 4/4/2"]),
            ("a.js", "function f(a) { for (const x of a) { if (a && a) { g(); } } }", &["f 4/4/2"]),
            ("a.ts", "function f(a: any) { for (const x of a) { if (a && a) { g(); } } }", &["f 4/4/2"]),
            ("A.java", "class A { void f(int[] a) { for (int x : a) { if (B && B) { g(); } } } }", &["f 4/4/2"]),
            ("A.cs", "class A { void F(int[] a) { foreach (int x in a) { if (B && B) { G(); } } } }", &["F 4/4/2"]),
            ("a.c", "void f(int a) { for (;;) { if (a && a) { g(); } } }", &["f 4/4/2"]),
        ]);
    }

    #[test]
    fn test_the_parameters_and_the_initializers_are_a_part_of_the_function() {
        assert_rows(&[
            (
                "a.js",
                "function f(a = b ? 1 : 2) { return a; }",
                &["f 2/1/1"],
            ),
            (
                "a.cpp",
                "struct A { int x; A(int y) : x(y ? 1 : 2) {} };",
                &["A 2/1/1"],
            ),
            (
                "a.py",
                "def f(a=1 if B else 2):\n    return a\n",
                &["f 2/1/1"],
            ),
            // The compiler evaluates these parts.
            (
                "b.cpp",
                "void f() noexcept(A && B) { static_assert(A && B); }",
                &["f 1/0/0"],
            ),
            (
                "A.java",
                "class A { @T(x = B ? 1 : 2) void f() {} }",
                &["f 1/0/0"],
            ),
            (
                "A.cs",
                "class A { [T(B ? 1 : 2)] void F() {} }",
                &["F 1/0/0"],
            ),
        ]);
    }

    /// Each decision point of a file is in exactly one function, or outside
    /// the functions.
    #[test]
    fn test_each_decision_point_counts_one_time() {
        let nested = [
            ("a.go", "package p\nvar v = func(a bool) { if a { g() } }\nfunc f(a bool) { if a { h := func() { if a { g() } }; h() } }\n", 3),
            ("a.rs", "static V: fn(bool) = |a| { if a { g(); } };\nfn f(a: bool) { if a { g(); } fn h(a: bool) { let k = || if a { g(); }; } }\n", 3),
            ("a.py", "if A: g()\nclass C:\n    x = 1 if A else 2\n    def f(self):\n        if A: g()\n        h = lambda: 1 if A else 2\n", 4),
            ("a.js", "if (A) { g(); }\nfunction f(a) { if (a) { g(() => a ? 1 : 2); } class K { m() { if (a) { g(); } } } }\n", 4),
            ("a.ts", "if (A) { g(); }\nfunction f(a: any) { if (a) { g(() => a ? 1 : 2); } class K { m() { if (a) { g(); } } } }\n", 4),
            ("a.tsx", "const F = () => <div>{A ? 1 : 2}</div>;\nif (A) { g(); }\n", 2),
            ("a.jsx", "const F = () => <div>{A ? 1 : 2}</div>;\nif (A) { g(); }\n", 2),
            ("A.java", "class A { int x = B ? 1 : 2; { if (B) { g(); } } static { if (B) { g(); } } A() { if (B) { g(); } } Runnable r = () -> { if (B) { g(); } }; }", 5),
            ("a.c", "int x = 1 ? 2 : 3;\nvoid f(int a) { if (a) { g(); } }\n", 2),
            ("a.cpp", "struct A { int x = B ? 1 : 2; A() : x(B ? 1 : 2) { if (B) { g([] { if (B) { g(); } }); } } };\n", 4),
            ("A.cs", "class A { int x = B ? 1 : 2; int P { get { if (B) { G(); } return 1; } } void F() { void H() { if (B) { G(() => B ? 1 : 2); } } } }", 4),
            ("a.rb", "g if A\nclass C\n  h if A\n  def f(a)\n    g if a\n    k = -> { g if a }\n    a.each { |x| g if x }\n  end\nend\n", 5),
            ("a.php", "<?php\nif (A) { g(); }\n$v = fn($a) => $a ? 1 : 2;\nclass C { function f($a) { if ($a) { g(function() { if (A) { g(); } }); } } }\n", 4),
            ("a.sh", "if a; then b; fi\nf() {\n  if a; then b; fi\n  h() {\n    if a; then b; fi\n  }\n}\n", 3),
        ];
        for (file, code, expected) in nested {
            let parsed = parse(file, code);
            let measures = FileMeasures::of(&parsed);
            let total: u32 = std::iter::once(&measures.outside)
                .chain(&measures.functions)
                .map(|measure| measure.decisions)
                .sum();
            assert_eq!(total, expected, "{file}");
        }
    }
}
