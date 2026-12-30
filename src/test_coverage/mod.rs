//! Reads the coverage report that a test run made.
//!
//! Omen does not run the tests. It reads one of these formats:
//! - LCOV (`cargo llvm-cov --lcov`, `lcov`, `coverage lcov`, `nyc --reporter=lcov`)
//! - LLVM coverage JSON (`cargo llvm-cov --json`)
//! - Istanbul/NYC JSON (JavaScript/TypeScript)
//! - coverage.py JSON (Python)
//! - Go coverage profile (`go test -coverprofile`), and its JSON form

mod measure;

pub use measure::{go_modules, Coverage, FileLines, FileRow, ReportState};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::{Error, Result};

/// Coverage data parsed from a coverage report.
///
/// Maps file paths to the set of line numbers that are covered by tests.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoverageData {
    /// Map of file path to covered line numbers (1-indexed).
    pub files: HashMap<PathBuf, HashSet<u32>>,
    /// The first line of each statement, and whether the statement ran. The
    /// map has a file only when its report gives no last line, as coverage.py.
    /// A line in the middle of a statement has the state of the statement.
    #[serde(default)]
    pub statements: HashMap<PathBuf, BTreeMap<u32, bool>>,
    /// The executable lines of each file, and whether the line ran. The tool
    /// that wrote the report decides which lines are executable.
    #[serde(default)]
    pub lines: HashMap<PathBuf, BTreeMap<u32, bool>>,
    /// Each line of `lines` is the first line of a statement, thus no such
    /// line is empty.
    #[serde(default)]
    pub statement_starts: HashSet<PathBuf>,
}

/// Adds the state of a line. One run is sufficient.
fn add_line(lines: &mut BTreeMap<u32, bool>, line: u32, ran: bool) {
    *lines.entry(line).or_default() |= ran;
}

fn add_lines(lines: &mut BTreeMap<u32, bool>, other: BTreeMap<u32, bool>) {
    for (line, ran) in other {
        add_line(lines, line, ran);
    }
}

impl CoverageData {
    /// Create new empty coverage data.
    pub fn new() -> Self {
        Self::default()
    }

    /// Check if a specific location is covered by tests.
    ///
    /// Returns `true` if the line is covered, `false` if not covered or file not found.
    pub fn is_covered(&self, path: &Path, line: u32) -> bool {
        if let Some(statements) = self.statements.get(path) {
            let statement = statements.range(..=line).next_back();
            return statement.is_some_and(|(_, ran)| *ran);
        }
        self.files
            .get(path)
            .map(|lines| lines.contains(&line))
            .unwrap_or(false)
    }

    /// Get total number of covered files.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Get total number of covered lines across all files.
    pub fn total_covered_lines(&self) -> usize {
        self.files.values().map(|lines| lines.len()).sum()
    }

    /// Merge coverage data from another source.
    pub fn merge(&mut self, other: CoverageData) {
        for (path, lines) in other.files {
            self.files.entry(path).or_default().extend(lines);
        }
        for (path, statements) in other.statements {
            add_lines(self.statements.entry(path).or_default(), statements);
        }
        for (path, lines) in other.lines {
            add_lines(self.lines.entry(path).or_default(), lines);
        }
        self.statement_starts.extend(other.statement_starts);
    }

    /// The data with the path that `resolve` gives to each file. A file
    /// without such a path is not in the result.
    fn map_paths(self, resolve: impl Fn(&Path) -> Option<PathBuf>) -> Self {
        let mut resolved = Self::new();
        for (path, lines) in self.files {
            if let Some(path) = resolve(&path) {
                resolved.files.entry(path).or_default().extend(lines);
            }
        }
        for (path, statements) in self.statements {
            if let Some(path) = resolve(&path) {
                add_lines(resolved.statements.entry(path).or_default(), statements);
            }
        }
        for (path, lines) in self.lines {
            if let Some(path) = resolve(&path) {
                add_lines(resolved.lines.entry(path).or_default(), lines);
            }
        }
        resolved.statement_starts = self
            .statement_starts
            .iter()
            .filter_map(|path| resolve(path))
            .collect();
        resolved
    }

    /// Give each file its path in the repository `root`.
    ///
    /// A report has absolute paths, paths relative to the repository, or, for
    /// Go, paths that start with the name of a module. `modules` has the name
    /// and the directory of each Go module. A path that is not in the
    /// repository stays out of the result. If the report has files and none is
    /// in the repository, the report is for a different checkout: an error.
    pub fn for_repository(self, root: &Path, modules: &[(String, PathBuf)]) -> Result<Self> {
        let canonical_root = root.canonicalize()?;
        let example = self.files.keys().min().cloned();
        let resolved = self.map_paths(|path| {
            let in_module = measure::in_module(path, modules);
            let file = canonical_root.join(in_module.as_deref().unwrap_or(path));
            let file = file.canonicalize().ok()?;
            Some(file.strip_prefix(&canonical_root).ok()?.to_path_buf())
        });
        match example {
            Some(example) if resolved.files.is_empty() => Err(Error::analysis(format!(
                "The coverage report has no file of {}. One file of the report is {}",
                root.display(),
                example.display()
            ))),
            _ => Ok(resolved),
        }
    }
}

// ============================================================================
// LLVM Coverage Format
// ============================================================================

#[derive(Debug, Deserialize)]
struct LlvmCoverageReport {
    data: Vec<LlvmCoverageData>,
    #[serde(rename = "type")]
    #[allow(dead_code)]
    report_type: Option<String>,
    #[allow(dead_code)]
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LlvmCoverageData {
    files: Vec<LlvmFileCoverage>,
}

#[derive(Debug, Deserialize)]
struct LlvmFileCoverage {
    filename: String,
    segments: Vec<LlvmSegment>,
}

// Segment format: [line, column, count, has_count, is_region_entry, is_gap]
type LlvmSegment = (u32, u32, u64, bool, bool, bool);

/// Parse LLVM coverage JSON output (from `cargo llvm-cov --json`).
pub fn parse_llvm_cov(path: &Path) -> Result<CoverageData> {
    let content = fs::read_to_string(path)?;
    parse_llvm_cov_str(&content)
}

fn parse_llvm_cov_str(content: &str) -> Result<CoverageData> {
    let report: LlvmCoverageReport = serde_json::from_str(content)
        .map_err(|e| Error::analysis(format!("Failed to parse LLVM coverage JSON: {e}")))?;

    let mut coverage = CoverageData::new();

    for data in report.data {
        for file in data.files {
            let path = PathBuf::from(&file.filename);
            let executable = llvm_lines(&file.segments);
            add_lines(coverage.lines.entry(path.clone()).or_default(), executable);
            let covered_lines = coverage.files.entry(path).or_default();

            // A segment has the count of the code up to the next segment.
            for (position, segment) in file.segments.iter().enumerate() {
                let (line, _column, count, has_count, _is_entry, is_gap) = *segment;
                if !has_count || count == 0 || is_gap {
                    continue;
                }
                let last_line = match file.segments.get(position + 1) {
                    Some(&(next, column, ..)) if column <= 1 => next.saturating_sub(1),
                    Some(&(next, ..)) => next,
                    None => line,
                };
                covered_lines.extend(line..=last_line.max(line));
            }
        }
    }

    Ok(coverage)
}

/// The executable lines of a file, as `llvm-cov` counts them.
///
/// A line is executable when the code of the segment before the line continues
/// on it, or when a region with a count starts on it. Its count is the largest
/// of these counts. A line where the preprocessor starts to skip code is not
/// executable.
fn llvm_lines(segments: &[LlvmSegment]) -> BTreeMap<u32, bool> {
    let mut lines = BTreeMap::new();
    let mut before: Option<&LlvmSegment> = None;
    let mut rest = segments;
    while let Some((line, ..)) = rest.first() {
        let line = *line;
        let on_line = rest.partition_point(|segment| segment.0 <= line);
        let (here, next) = rest.split_at(on_line);
        let starts = |segment: &&LlvmSegment| segment.3 && segment.4;
        let skipped = here.first().is_some_and(|first| !first.3 && first.4);
        let continued = before.filter(|segment| segment.3);
        if here.iter().any(|segment| starts(&segment)) || (continued.is_some() && !skipped) {
            let ran = continued.is_some_and(|segment| segment.2 > 0)
                || here
                    .iter()
                    .filter(starts)
                    .any(|segment| !segment.5 && segment.2 > 0);
            add_line(&mut lines, line, ran);
        }
        // The last segment of the line has the lines up to the next segment.
        before = here.last();
        if let (Some(last), Some((until, ..))) = (before.filter(|last| last.3), next.first()) {
            for line in line + 1..*until {
                add_line(&mut lines, line, last.2 > 0);
            }
        }
        rest = next;
    }
    lines
}

// ============================================================================
// Istanbul/NYC Coverage Format
// ============================================================================

#[derive(Debug, Deserialize)]
struct IstanbulFileCoverage {
    path: String,
    #[serde(rename = "statementMap")]
    statement_map: HashMap<String, IstanbulLocation>,
    s: HashMap<String, u64>,
}

#[derive(Debug, Deserialize)]
struct IstanbulLocation {
    start: IstanbulPosition,
    end: IstanbulPosition,
}

/// The report can have a position without a value: `null`.
#[derive(Debug, Deserialize)]
struct IstanbulPosition {
    line: Option<u32>,
}

/// Parse Istanbul/NYC coverage JSON output.
pub fn parse_istanbul(path: &Path) -> Result<CoverageData> {
    let content = fs::read_to_string(path)?;
    parse_istanbul_str(&content)
}

fn parse_istanbul_str(content: &str) -> Result<CoverageData> {
    let report: HashMap<String, IstanbulFileCoverage> = serde_json::from_str(content)
        .map_err(|e| Error::analysis(format!("Failed to parse Istanbul coverage JSON: {e}")))?;

    let mut coverage = CoverageData::new();

    for file_coverage in report.values() {
        let path = PathBuf::from(&file_coverage.path);

        // A statement can contain other statements, for example the body of a
        // function. The shortest statement at a line gives the state of the
        // line. If two have the same length, one that ran is sufficient.
        let mut lines: HashMap<u32, (u32, bool)> = HashMap::new();
        // Istanbul counts the first line of each statement as executable.
        let executable = coverage.lines.entry(path.clone()).or_default();
        for (stmt_id, location) in &file_coverage.statement_map {
            let (Some(start), Some(&count)) = (location.start.line, file_coverage.s.get(stmt_id))
            else {
                continue;
            };
            let end = location.end.line.unwrap_or(start).max(start);
            let state = (end - start, count > 0);
            add_line(executable, start, count > 0);
            for line in start..=end {
                let known = lines.entry(line).or_insert(state);
                if state.0 < known.0 {
                    *known = state;
                } else if state.0 == known.0 {
                    known.1 |= state.1;
                }
            }
        }
        let covered_lines = lines
            .into_iter()
            .filter(|(_, (_, ran))| *ran)
            .map(|(line, _)| line)
            .collect();
        coverage.statement_starts.insert(path.clone());
        coverage.files.insert(path, covered_lines);
    }

    Ok(coverage)
}

// ============================================================================
// coverage.py Format
// ============================================================================

#[derive(Debug, Deserialize)]
struct CoveragePyReport {
    files: HashMap<String, CoveragePyFile>,
}

#[derive(Debug, Deserialize)]
struct CoveragePyFile {
    executed_lines: Vec<u32>,
    #[serde(default)]
    missing_lines: Vec<u32>,
    #[serde(default)]
    excluded_lines: Vec<u32>,
}

/// Parse coverage.py JSON output.
pub fn parse_coverage_py(path: &Path) -> Result<CoverageData> {
    let content = fs::read_to_string(path)?;
    parse_coverage_py_str(&content)
}

fn parse_coverage_py_str(content: &str) -> Result<CoverageData> {
    let report: CoveragePyReport = serde_json::from_str(content)
        .map_err(|e| Error::analysis(format!("Failed to parse coverage.py JSON: {e}")))?;

    let mut coverage = CoverageData::new();

    for (file_path, file_data) in report.files {
        let path = PathBuf::from(file_path);
        let not_run = file_data
            .missing_lines
            .iter()
            .chain(&file_data.excluded_lines)
            .map(|line| (*line, false));
        let run = file_data.executed_lines.iter().map(|line| (*line, true));
        // An excluded line is not a part of the measure.
        let missing = file_data.missing_lines.iter().map(|line| (*line, false));
        coverage
            .lines
            .insert(path.clone(), missing.chain(run.clone()).collect());
        coverage.statement_starts.insert(path.clone());
        coverage
            .statements
            .insert(path.clone(), not_run.chain(run).collect());
        coverage
            .files
            .insert(path, file_data.executed_lines.into_iter().collect());
    }

    Ok(coverage)
}

// ============================================================================
// Go Coverage Support
// ============================================================================

/// Go coverage JSON structure (from `go tool cover -json`).
#[derive(Debug, Deserialize)]
struct GoCoverReport {
    #[serde(rename = "Packages")]
    packages: Vec<GoCoverPackage>,
}

#[derive(Debug, Deserialize)]
struct GoCoverPackage {
    #[serde(rename = "Files")]
    files: Option<Vec<GoCoverFile>>,
}

#[derive(Debug, Deserialize)]
struct GoCoverFile {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Lines")]
    lines: Option<Vec<GoCoverLine>>,
}

#[derive(Debug, Deserialize)]
struct GoCoverLine {
    #[serde(rename = "StartLine")]
    start_line: u32,
    #[serde(rename = "EndLine")]
    end_line: u32,
    #[serde(rename = "Count")]
    count: u32,
}

/// Parse Go coverage JSON output.
pub fn parse_go_cover(path: &Path) -> Result<CoverageData> {
    let content = fs::read_to_string(path)?;
    parse_go_cover_str(&content)
}

fn parse_go_cover_str(content: &str) -> Result<CoverageData> {
    let report: GoCoverReport = serde_json::from_str(content)
        .map_err(|e| Error::analysis(format!("Failed to parse Go coverage JSON: {e}")))?;

    let mut coverage = CoverageData::new();

    for package in report.packages {
        if let Some(files) = package.files {
            for file in files {
                let path = PathBuf::from(&file.name);
                let mut covered_lines = HashSet::new();
                let executable = coverage.lines.entry(path.clone()).or_default();

                if let Some(lines) = file.lines {
                    for line in lines {
                        for number in line.start_line..=line.end_line {
                            add_line(executable, number, line.count > 0);
                        }
                        // Only include lines that were executed (count > 0)
                        if line.count > 0 {
                            for line_num in line.start_line..=line.end_line {
                                covered_lines.insert(line_num);
                            }
                        }
                    }
                }

                coverage.files.insert(path, covered_lines);
            }
        }
    }

    Ok(coverage)
}

/// Parse a Go coverage profile. Each line after the mode has the form
/// `file.go:startLine.startColumn,endLine.endColumn statements count`.
fn parse_go_profile_str(content: &str) -> Result<CoverageData> {
    let mut coverage = CoverageData::new();
    for line in content.lines() {
        if line.is_empty() || line.starts_with("mode:") {
            continue;
        }
        let (path, first, last, count) = parse_go_profile_line(line).ok_or_else(|| {
            Error::analysis(format!("Failed to parse the Go coverage profile: {line}"))
        })?;
        let path = PathBuf::from(path);
        let executable = coverage.lines.entry(path.clone()).or_default();
        for number in first..=last {
            add_line(executable, number, count > 0);
        }
        let covered_lines = coverage.files.entry(path).or_default();
        if count > 0 {
            covered_lines.extend(first..=last);
        }
    }
    Ok(coverage)
}

/// The file, the first line, the last line, and the count of a block.
fn parse_go_profile_line(line: &str) -> Option<(&str, u32, u32, u64)> {
    let (path, block) = line.rsplit_once(':')?;
    let mut fields = block.split(' ');
    let (start, end) = fields.next()?.split_once(',')?;
    let line_of = |position: &str| position.split_once('.')?.0.parse::<u32>().ok();
    let count = fields.nth(1)?.parse().ok()?;
    Some((path, line_of(start)?, line_of(end)?, count))
}

// ============================================================================
// LCOV Format
// ============================================================================

/// Parse an LCOV report. A record starts with `SF:<path>` and ends with
/// `end_of_record`. Each `DA:<line>,<count>` is an executable line, and the
/// parser needs no other field. A file can have more than one record.
fn parse_lcov_str(content: &str) -> Result<CoverageData> {
    let mut coverage = CoverageData::new();
    let mut file: Option<PathBuf> = None;
    for (number, line) in content.lines().enumerate() {
        let line = line.trim();
        let error = |what: &str| {
            Err(Error::analysis(format!(
                "Failed to parse the LCOV report: {what} in line {}: {line}",
                number + 1
            )))
        };
        if let Some(path) = line.strip_prefix("SF:") {
            let path = PathBuf::from(path.trim());
            coverage.files.entry(path.clone()).or_default();
            coverage.lines.entry(path.clone()).or_default();
            file = Some(path);
        } else if let Some(data) = line.strip_prefix("DA:") {
            let mut fields = data.split(',').map(str::trim);
            let parsed = fields
                .next()
                .and_then(|line| line.parse::<u32>().ok())
                .zip(fields.next().and_then(|count| count.parse::<u64>().ok()));
            let Some((executable, count)) = parsed else {
                return error("the line or the count is not a number");
            };
            let Some(path) = &file else {
                return error("a line without a file");
            };
            let lines = coverage.lines.entry(path.clone()).or_default();
            add_line(lines, executable, count > 0);
        } else if line == "end_of_record" {
            file = None;
        }
    }
    for (path, lines) in &coverage.lines {
        let covered = lines.iter().filter(|(_, ran)| **ran).map(|(line, _)| *line);
        coverage.files.insert(path.clone(), covered.collect());
    }
    // As coverage.py, a report can have only the first line of a statement.
    coverage.statements = coverage.lines.clone();
    Ok(coverage)
}

/// The first line of an LCOV report is a test name, a file, or a comment.
fn is_lcov(content: &str) -> bool {
    !content.trim_start().starts_with(['{', '['])
        && content
            .lines()
            .any(|line| line.trim_start().starts_with("SF:"))
}

/// Automatically detect coverage format and parse.
pub fn parse_auto(path: &Path) -> Result<CoverageData> {
    let content = fs::read_to_string(path).map_err(|error| {
        Error::InvalidArgument(format!(
            "Failed to read the coverage file {}: {error}",
            path.display()
        ))
    })?;

    if content.starts_with("mode:") {
        return parse_go_profile_str(&content);
    }

    if is_lcov(&content) {
        return parse_lcov_str(&content);
    }

    // Try LLVM format first (has "type" field)
    if content.contains("\"type\"") && content.contains("llvm.coverage") {
        return parse_llvm_cov_str(&content);
    }

    // Try coverage.py format (has "files" with "executed_lines")
    if content.contains("\"executed_lines\"") {
        return parse_coverage_py_str(&content);
    }

    // Try Istanbul format (has "statementMap")
    if content.contains("\"statementMap\"") {
        return parse_istanbul_str(&content);
    }

    // Try Go coverage format (has "Packages" with "Files")
    if content.contains("\"Packages\"") && content.contains("\"StartLine\"") {
        return parse_go_cover_str(&content);
    }

    Err(Error::InvalidArgument(format!(
        "The format of the coverage file {} is not known. Supported: lcov, llvm-cov, istanbul, coverage.py, go-cover",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("coverage")
            .join(name)
    }

    // ========================================================================
    // CoverageData tests
    // ========================================================================

    #[test]
    fn test_coverage_data_new_is_empty() {
        let coverage = CoverageData::new();
        assert!(coverage.files.is_empty());
        assert_eq!(coverage.file_count(), 0);
        assert_eq!(coverage.total_covered_lines(), 0);
    }

    #[test]
    fn test_coverage_data_is_covered_returns_true_for_covered_line() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        lines.insert(20);
        coverage.files.insert(path.clone(), lines);

        assert!(coverage.is_covered(&path, 10));
        assert!(coverage.is_covered(&path, 20));
    }

    #[test]
    fn test_coverage_data_is_covered_returns_false_for_uncovered_line() {
        let mut coverage = CoverageData::new();
        let path = PathBuf::from("src/main.rs");
        let mut lines = HashSet::new();
        lines.insert(10);
        coverage.files.insert(path.clone(), lines);

        assert!(!coverage.is_covered(&path, 15));
        assert!(!coverage.is_covered(&path, 1));
    }

    #[test]
    fn test_coverage_data_is_covered_returns_false_for_unknown_file() {
        let coverage = CoverageData::new();
        let path = PathBuf::from("nonexistent.rs");

        assert!(!coverage.is_covered(&path, 10));
    }

    #[test]
    fn test_coverage_data_merge() {
        let mut coverage1 = CoverageData::new();
        let path1 = PathBuf::from("src/a.rs");
        let mut lines1 = HashSet::new();
        lines1.insert(1);
        lines1.insert(2);
        coverage1.files.insert(path1, lines1);

        let mut coverage2 = CoverageData::new();
        let path2 = PathBuf::from("src/b.rs");
        let mut lines2 = HashSet::new();
        lines2.insert(10);
        coverage2.files.insert(path2, lines2);

        // Also add overlapping file
        let path1_again = PathBuf::from("src/a.rs");
        let mut more_lines = HashSet::new();
        more_lines.insert(3);
        coverage2.files.insert(path1_again, more_lines);

        coverage1.merge(coverage2);

        assert_eq!(coverage1.file_count(), 2);
        assert!(coverage1.is_covered(&PathBuf::from("src/a.rs"), 1));
        assert!(coverage1.is_covered(&PathBuf::from("src/a.rs"), 2));
        assert!(coverage1.is_covered(&PathBuf::from("src/a.rs"), 3));
        assert!(coverage1.is_covered(&PathBuf::from("src/b.rs"), 10));
    }

    #[test]
    fn test_coverage_data_file_count() {
        let mut coverage = CoverageData::new();
        assert_eq!(coverage.file_count(), 0);

        coverage.files.insert(PathBuf::from("a.rs"), HashSet::new());
        assert_eq!(coverage.file_count(), 1);

        coverage.files.insert(PathBuf::from("b.rs"), HashSet::new());
        assert_eq!(coverage.file_count(), 2);
    }

    #[test]
    fn test_coverage_data_total_covered_lines() {
        let mut coverage = CoverageData::new();
        assert_eq!(coverage.total_covered_lines(), 0);

        let mut lines1 = HashSet::new();
        lines1.insert(1);
        lines1.insert(2);
        coverage.files.insert(PathBuf::from("a.rs"), lines1);

        let mut lines2 = HashSet::new();
        lines2.insert(10);
        lines2.insert(20);
        lines2.insert(30);
        coverage.files.insert(PathBuf::from("b.rs"), lines2);

        assert_eq!(coverage.total_covered_lines(), 5);
    }

    // ========================================================================
    // LLVM coverage parser tests
    // ========================================================================

    #[test]
    fn test_parse_llvm_cov_valid() {
        let path = fixture_path("llvm-cov.json");
        let coverage = parse_llvm_cov(&path).expect("Failed to parse");

        assert_eq!(coverage.file_count(), 2);
        assert!(coverage.is_covered(&PathBuf::from("src/main.rs"), 1));
        assert!(coverage.is_covered(&PathBuf::from("src/main.rs"), 2));
        assert!(!coverage.is_covered(&PathBuf::from("src/main.rs"), 3)); // count=0
        assert!(coverage.is_covered(&PathBuf::from("src/lib.rs"), 1));
    }

    #[test]
    fn test_parse_llvm_cov_uncovered_lines() {
        let path = fixture_path("llvm-cov.json");
        let coverage = parse_llvm_cov(&path).expect("Failed to parse");

        // Lines with count=0 should not be covered
        assert!(!coverage.is_covered(&PathBuf::from("src/main.rs"), 3));
        assert!(!coverage.is_covered(&PathBuf::from("src/main.rs"), 11));
        assert!(!coverage.is_covered(&PathBuf::from("src/main.rs"), 12));
    }

    #[test]
    fn test_parse_llvm_cov_nonexistent_file() {
        let path = PathBuf::from("/nonexistent/coverage.json");
        let result = parse_llvm_cov(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_llvm_cov_malformed() {
        let path = fixture_path("malformed.json");
        let result = parse_llvm_cov(&path);
        assert!(result.is_err());
    }

    // ========================================================================
    // Istanbul parser tests
    // ========================================================================

    #[test]
    fn test_parse_istanbul_valid() {
        let path = fixture_path("istanbul.json");
        let coverage = parse_istanbul(&path).expect("Failed to parse");

        assert_eq!(coverage.file_count(), 2);
        assert!(coverage.is_covered(&PathBuf::from("src/index.ts"), 1));
        assert!(coverage.is_covered(&PathBuf::from("src/index.ts"), 2));
        assert!(coverage.is_covered(&PathBuf::from("src/index.ts"), 10));
        assert!(!coverage.is_covered(&PathBuf::from("src/index.ts"), 5)); // count=0
    }

    #[test]
    fn test_parse_istanbul_uncovered_statements() {
        let path = fixture_path("istanbul.json");
        let coverage = parse_istanbul(&path).expect("Failed to parse");

        // Statements with count=0 should not be covered
        assert!(!coverage.is_covered(&PathBuf::from("src/index.ts"), 5));
        assert!(!coverage.is_covered(&PathBuf::from("src/utils.ts"), 3));
    }

    #[test]
    fn test_parse_istanbul_nonexistent_file() {
        let path = PathBuf::from("/nonexistent/coverage.json");
        let result = parse_istanbul(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_istanbul_malformed() {
        let path = fixture_path("malformed.json");
        let result = parse_istanbul(&path);
        assert!(result.is_err());
    }

    // ========================================================================
    // coverage.py parser tests
    // ========================================================================

    #[test]
    fn test_parse_coverage_py_valid() {
        let path = fixture_path("coverage-py.json");
        let coverage = parse_coverage_py(&path).expect("Failed to parse");

        assert_eq!(coverage.file_count(), 2);
        assert!(coverage.is_covered(&PathBuf::from("src/main.py"), 1));
        assert!(coverage.is_covered(&PathBuf::from("src/main.py"), 2));
        assert!(coverage.is_covered(&PathBuf::from("src/main.py"), 15));
        assert!(!coverage.is_covered(&PathBuf::from("src/main.py"), 4)); // missing
    }

    #[test]
    fn test_parse_coverage_py_executed_lines() {
        let path = fixture_path("coverage-py.json");
        let coverage = parse_coverage_py(&path).expect("Failed to parse");

        // Check specific executed lines from fixture
        let main_py = PathBuf::from("src/main.py");
        for line in [1, 2, 3, 5, 8, 10, 15] {
            assert!(
                coverage.is_covered(&main_py, line),
                "Line {line} should be covered"
            );
        }
    }

    #[test]
    fn test_parse_coverage_py_missing_lines() {
        let path = fixture_path("coverage-py.json");
        let coverage = parse_coverage_py(&path).expect("Failed to parse");

        // Check missing lines from fixture
        let main_py = PathBuf::from("src/main.py");
        for line in [4, 6, 7, 11, 12] {
            assert!(
                !coverage.is_covered(&main_py, line),
                "Line {line} should NOT be covered"
            );
        }
    }

    #[test]
    fn test_parse_coverage_py_nonexistent_file() {
        let path = PathBuf::from("/nonexistent/coverage.json");
        let result = parse_coverage_py(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_coverage_py_malformed() {
        let path = fixture_path("malformed.json");
        let result = parse_coverage_py(&path);
        assert!(result.is_err());
    }

    // ========================================================================
    // Go coverage parser tests
    // ========================================================================

    #[test]
    fn test_parse_go_cover_valid() {
        let path = fixture_path("go-cover.json");
        let coverage = parse_go_cover(&path).expect("Failed to parse");

        assert_eq!(coverage.file_count(), 2);
        // main.go lines 10, 11, 20-22 have count > 0
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 10));
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 11));
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 20));
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 21));
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 22));
        // Line 15 has count=0
        assert!(!coverage.is_covered(&PathBuf::from("main.go"), 15));
        // utils.go
        assert!(coverage.is_covered(&PathBuf::from("utils.go"), 5));
        assert!(coverage.is_covered(&PathBuf::from("utils.go"), 8));
        assert!(coverage.is_covered(&PathBuf::from("utils.go"), 9));
        assert!(coverage.is_covered(&PathBuf::from("utils.go"), 10));
    }

    #[test]
    fn test_parse_go_cover_uncovered_lines() {
        let path = fixture_path("go-cover.json");
        let coverage = parse_go_cover(&path).expect("Failed to parse");

        // Line 15 has count=0, should not be covered
        assert!(!coverage.is_covered(&PathBuf::from("main.go"), 15));
    }

    #[test]
    fn test_parse_go_cover_nonexistent_file() {
        let path = PathBuf::from("/nonexistent/coverage.json");
        let result = parse_go_cover(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_a_go_profile_gives_the_lines_of_each_block() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cover.out");
        fs::write(
            &path,
            "mode: set\n\
             example.com/shop/cart/cart.go:3.20,5.2 1 1\n\
             example.com/shop/cart/cart.go:7.20,9.2 1 0\n",
        )
        .unwrap();

        let coverage = parse_auto(&path).unwrap();

        let file = Path::new("example.com/shop/cart/cart.go");
        let covered: Vec<u32> = (1..=10)
            .filter(|line| coverage.is_covered(file, *line))
            .collect();
        assert_eq!(covered, [3, 4, 5]);
        assert!(parse_go_profile_str("mode: set\nnot a block\n").is_err());
    }

    /// `fn f(a: bool) {` and its body in lines 1 to 5, and a branch in lines 3
    /// and 4 that did not run.
    #[test]
    fn test_an_llvm_region_covers_each_of_its_lines() {
        let coverage = parse_llvm_cov_str(
            r#"{"type":"llvm.coverage.json.export","version":"3.0.1","data":[{"files":[
                {"filename":"src/a.rs","segments":[
                    [1,1,4,true,true,false],[3,10,0,true,true,false],
                    [4,6,4,true,false,false],[5,2,0,false,false,false]]},
                {"filename":"src/b.rs","segments":[[1,1,0,true,true,false]]}]}]}"#,
        )
        .unwrap();

        let covered: Vec<u32> = (1..=6)
            .filter(|line| coverage.is_covered(Path::new("src/a.rs"), *line))
            .collect();
        assert_eq!(covered, [1, 2, 3, 4, 5]);
        assert!(!coverage.is_covered(Path::new("src/b.rs"), 1));
    }

    #[test]
    fn test_the_inner_istanbul_statement_gives_the_state_of_a_line() {
        let coverage = parse_istanbul_str(
            r#"{"/r/a.js":{"path":"/r/a.js","statementMap":{
                "0":{"start":{"line":1,"column":0},"end":{"line":5,"column":2}},
                "1":{"start":{"line":3,"column":2},"end":{"line":4,"column":9}},
                "2":{"start":{"line":7,"column":0},"end":{"line":7,"column":null}}},
                "s":{"0":1,"1":0,"2":1}}}"#,
        )
        .unwrap();

        let covered: Vec<u32> = (1..=8)
            .filter(|line| coverage.is_covered(Path::new("/r/a.js"), *line))
            .collect();
        assert_eq!(covered, [1, 2, 5, 7]);
    }

    /// coverage.py lists the first line of a statement only.
    #[test]
    fn test_a_line_in_a_python_statement_has_the_state_of_the_statement() {
        let coverage = parse_coverage_py_str(
            r#"{"files":{"a.py":{"executed_lines":[1,2],"missing_lines":[5],"excluded_lines":[]}}}"#,
        )
        .unwrap();

        let covered: Vec<u32> = (1..=7)
            .filter(|line| coverage.is_covered(Path::new("a.py"), *line))
            .collect();
        assert_eq!(covered, [1, 2, 3, 4]);
    }

    #[test]
    fn test_each_form_of_path_gives_the_file_of_the_repository() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("tools/cmd")).unwrap();
        for name in ["a.rs", "b.rs", "tools/cmd/main.go", "main.go"] {
            fs::write(root.join(name), "").unwrap();
        }
        let modules = [
            ("example.com/shop".to_string(), PathBuf::new()),
            ("example.com/shop/tools".to_string(), PathBuf::from("tools")),
        ];
        let mut coverage = CoverageData::new();
        for name in [
            root.join("a.rs"),
            PathBuf::from("b.rs"),
            PathBuf::from("example.com/shop/main.go"),
            PathBuf::from("example.com/shop/tools/cmd/main.go"),
            PathBuf::from("/a/different/checkout/a.rs"),
        ] {
            coverage.files.insert(name, HashSet::from([1]));
        }

        let coverage = coverage.for_repository(root, &modules).unwrap();

        let mut files: Vec<_> = coverage.files.keys().cloned().collect();
        files.sort();
        assert_eq!(
            files,
            ["a.rs", "b.rs", "main.go", "tools/cmd/main.go"].map(PathBuf::from)
        );
    }

    #[test]
    fn test_a_report_of_a_different_checkout_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let mut coverage = CoverageData::new();
        coverage
            .files
            .insert(PathBuf::from("/ci/build/a.rs"), HashSet::from([1]));

        let error = coverage.for_repository(temp.path(), &[]).unwrap_err();

        assert!(error.to_string().contains("/ci/build/a.rs"), "{error}");
        let empty = CoverageData::new();
        assert!(empty.for_repository(temp.path(), &[]).is_ok());
    }

    // ========================================================================
    // Auto-detection tests
    // ========================================================================

    #[test]
    fn test_parse_auto_go_cover() {
        let path = fixture_path("go-cover.json");
        let coverage = parse_auto(&path).expect("Failed to parse");

        assert!(coverage.file_count() > 0);
        assert!(coverage.is_covered(&PathBuf::from("main.go"), 10));
    }

    #[test]
    fn test_parse_auto_llvm() {
        let path = fixture_path("llvm-cov.json");
        let coverage = parse_auto(&path).expect("Failed to parse");

        assert!(coverage.file_count() > 0);
        assert!(coverage.is_covered(&PathBuf::from("src/main.rs"), 1));
    }

    #[test]
    fn test_parse_auto_istanbul() {
        let path = fixture_path("istanbul.json");
        let coverage = parse_auto(&path).expect("Failed to parse");

        assert!(coverage.file_count() > 0);
        assert!(coverage.is_covered(&PathBuf::from("src/index.ts"), 1));
    }

    #[test]
    fn test_parse_auto_coverage_py() {
        let path = fixture_path("coverage-py.json");
        let coverage = parse_auto(&path).expect("Failed to parse");

        assert!(coverage.file_count() > 0);
        assert!(coverage.is_covered(&PathBuf::from("src/main.py"), 1));
    }

    #[test]
    fn test_parse_auto_unknown_format() {
        let path = fixture_path("malformed.json");
        let result = parse_auto(&path);
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_auto_empty_file() {
        let path = fixture_path("empty.json");
        let result = parse_auto(&path);
        assert!(result.is_err());
    }

    // ========================================================================
    // Serialization tests
    // ========================================================================

    #[test]
    fn test_coverage_data_serialization() {
        let mut coverage = CoverageData::new();
        let mut lines = HashSet::new();
        lines.insert(1);
        lines.insert(2);
        coverage.files.insert(PathBuf::from("test.rs"), lines);

        let json = serde_json::to_string(&coverage).expect("serialize");
        let deserialized: CoverageData = serde_json::from_str(&json).expect("deserialize");

        assert_eq!(deserialized.file_count(), 1);
        assert!(deserialized.is_covered(&PathBuf::from("test.rs"), 1));
        assert!(deserialized.is_covered(&PathBuf::from("test.rs"), 2));
    }

    // ========================================================================
    // Executable lines
    // ========================================================================

    fn states(coverage: &CoverageData, file: &str) -> Vec<(u32, bool)> {
        let lines = &coverage.lines[Path::new(file)];
        lines.iter().map(|(line, ran)| (*line, *ran)).collect()
    }

    #[test]
    fn test_lcov_gives_the_executable_lines_and_the_covered_lines() {
        let coverage = parse_lcov_str(
            "TN:\nSF:src/a.rb\nFN:1,run\nFNDA:1,run\nDA:1,3\nDA:2,0,checksum\nBRDA:2,0,0,-\n\
             LF:2\nLH:1\nend_of_record\nSF:src/a.rb\nDA:2,1\nDA:9,0\nend_of_record\n",
        )
        .unwrap();
        assert_eq!(
            states(&coverage, "src/a.rb"),
            [(1, true), (2, true), (9, false)]
        );
        assert!(coverage.is_covered(Path::new("src/a.rb"), 2));
        // The line is in the statement of line 2.
        assert!(coverage.is_covered(Path::new("src/a.rb"), 3));
        assert!(!coverage.is_covered(Path::new("src/a.rb"), 9));
    }

    #[test]
    fn test_an_lcov_line_that_is_not_correct_is_an_error() {
        for text in ["DA:1,1\n", "SF:a.c\nDA:x,1\n", "SF:a.c\nDA:1\n"] {
            let error = parse_lcov_str(text).unwrap_err().to_string();
            assert!(error.contains("LCOV"), "{error}");
        }
    }

    #[test]
    fn test_parse_auto_lcov() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("lcov.info");
        fs::write(&path, "SF:a.c\r\nDA:1,1\r\nend_of_record\r\n").unwrap();
        let coverage = parse_auto(&path).unwrap();
        assert_eq!(states(&coverage, "a.c"), [(1, true)]);
        fs::write(&path, "TN:\n").unwrap();
        assert!(parse_auto(&path).unwrap_err().to_string().contains("lcov"));
    }

    /// The two files are the exports of one run by `llvm-cov`, which gives the
    /// segments in the JSON and the lines in the LCOV report.
    #[test]
    fn test_llvm_json_gives_the_lines_of_the_lcov_export() {
        let json = parse_auto(&fixture_path("llvm-lines.json")).unwrap();
        let lcov = parse_auto(&fixture_path("llvm-lines.info")).unwrap();
        assert_eq!(json.lines, lcov.lines);
        assert_eq!(states(&json, "/repo/src/shapes.rs").len(), 48);
    }

    /// `llvm-cov show` gives these counts for this source:
    /// `fn f(a: bool) {`, `    if a {`, `        run();`, `    }`, `}`, an empty
    /// line, and code that the compiler skipped.
    #[test]
    fn test_llvm_counts_the_line_of_a_branch_and_the_line_in_it() {
        let coverage = parse_llvm_cov_str(
            r#"{"type":"llvm.coverage.json.export","version":"3.0.1","data":[{"files":[
                {"filename":"src/a.rs","segments":[
                    [1,1,4,true,true,false],[2,8,4,true,true,false],[2,9,0,true,true,true],
                    [2,10,0,true,true,false],[4,6,4,true,false,false],[5,2,0,false,false,false],
                    [7,1,0,false,true,false],[9,1,0,false,false,false]]}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            states(&coverage, "src/a.rs"),
            [(1, true), (2, true), (3, false), (4, false), (5, true)]
        );
    }

    #[test]
    fn test_each_format_gives_the_lines_that_did_not_run() {
        let istanbul = parse_istanbul_str(
            r#"{"/r/a.js":{"path":"/r/a.js","statementMap":{
                "0":{"start":{"line":1,"column":0},"end":{"line":5,"column":2}},
                "1":{"start":{"line":3,"column":2},"end":{"line":4,"column":9}}},
                "s":{"0":1,"1":0}}}"#,
        )
        .unwrap();
        assert_eq!(states(&istanbul, "/r/a.js"), [(1, true), (3, false)]);

        let python = parse_coverage_py_str(
            r#"{"files":{"a.py":{"executed_lines":[1,2],"missing_lines":[5],"excluded_lines":[7]}}}"#,
        )
        .unwrap();
        assert_eq!(states(&python, "a.py"), [(1, true), (2, true), (5, false)]);

        let go = parse_go_profile_str(
            "mode: set\nm/a.go:3.20,5.2 1 1\nm/a.go:5.2,6.2 1 0\nm/a.go:3.20,5.2 1 0\n",
        )
        .unwrap();
        assert_eq!(
            states(&go, "m/a.go"),
            [(3, true), (4, true), (5, true), (6, false)]
        );

        let go = parse_go_cover(&fixture_path("go-cover.json")).unwrap();
        assert!(states(&go, "main.go").contains(&(15, false)));
    }
}
