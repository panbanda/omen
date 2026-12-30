//! SATD (Self-Admitted Technical Debt) analyzer.
//!
//! Finds TODO, FIXME, HACK, and other debt markers in comments. omen:ignore

use std::ops::Range;
use std::path::Path;
use std::time::Instant;

use rayon::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Language, Result, SourceFile};
use crate::parser::queries::{get_comment_node_types, satd};
use crate::parser::{walk_preorder, ParseResult, Parser, Walk};

/// SATD analyzer.
pub struct Analyzer {
    /// Compiled regex patterns for each category.
    patterns: Vec<(String, Regex, f64)>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// Create a new SATD analyzer.
    pub fn new() -> Self {
        let patterns = satd::all_categories()
            .iter()
            .map(|(category, markers, weight)| {
                let pattern = format!(r"(?i)\b({})\b", markers.join("|"));
                let regex = Regex::new(&pattern).expect("Invalid SATD pattern");
                (category.to_string(), regex, *weight)
            })
            .collect();

        Self { patterns }
    }

    pub fn with_custom_markers(mut self, markers: &[String]) -> Self {
        if !markers.is_empty() {
            let pattern = markers
                .iter()
                .map(|marker| regex::escape(marker))
                .collect::<Vec<_>>()
                .join("|");
            if let Ok(regex) = Regex::new(&format!(r"(?i)\b({pattern})\b")) {
                self.patterns.push(("custom".to_string(), regex, 1.0));
            }
        }
        self
    }

    /// Analyze a single file for SATD.
    pub fn analyze_file(&self, file: &SourceFile) -> Vec<SatdItem> {
        Parser::new()
            .parse_source(file)
            .map(|parsed| self.analyze_tree(file, &parsed))
            .unwrap_or_default()
    }

    fn analyze_tree(&self, file: &SourceFile, parsed: &ParseResult) -> Vec<SatdItem> {
        let lines: Vec<&[u8]> = parsed.source.split(|byte| *byte == b'\n').collect();
        let mut items: Vec<SatdItem> = Vec::new();
        for comment in comment_lines(parsed) {
            // One item for each line, also when the line has two comments.
            if items.last().is_some_and(|item| item.line == comment.line) {
                continue;
            }
            let whole_line = lines.get(comment.line as usize - 1).copied();
            if has_ignore_directive(&String::from_utf8_lossy(whole_line.unwrap_or_default())) {
                continue;
            }
            items.extend(self.item_of(file, &comment));
        }
        items
    }

    /// The item of the first category that has a marker in the text.
    fn item_of(&self, file: &SourceFile, comment: &CommentLine) -> Option<SatdItem> {
        self.patterns.iter().find_map(|(category, regex, weight)| {
            let mat = regex
                .find_iter(&comment.text)
                .find(|mat| category != "documentation" || !is_directive(&comment.text, mat))?;
            let marker = mat.as_str().to_uppercase();

            // A marker of the configuration is always debt. The tag rule
            // of a built-in security marker does not apply to it.
            let tag_rule = category != "custom" && satd::SECURITY.contains(&marker.as_str());
            let valid = if tag_rule {
                is_tag_at_comment_start(comment, &mat, file.language)
            } else {
                is_valid_satd_marker(&comment.text, mat.start(), &marker)
            };
            valid.then(|| SatdItem {
                file: file.path.to_string_lossy().to_string(),
                line: comment.line,
                category: category.clone(),
                severity: severity_from_weight(*weight),
                marker,
                text: comment.text.chars().take(200).collect(),
                weight: *weight,
            })
        })
    }
}

/// Whether the marker is between two colons, as in the RDoc directive
/// `:nodoc:` and in the Sphinx role `:doc:`. These hide or link the
/// documentation, and they are not debt.
fn is_directive(text: &str, found: &regex::Match<'_>) -> bool {
    text[..found.start()].ends_with(':') && text[found.end()..].starts_with(':')
}

/// The part of a comment that is on one line.
struct CommentLine {
    /// The line in the file. Lines start at 1.
    line: u32,
    /// The text without the spaces around it.
    text: String,
    /// The comment starts on this line, so the text starts with a delimiter.
    first: bool,
}

/// The number of times that omen parses the rest of a Bash file again. It
/// keeps the time linear in the size of the file.
const MAX_RESTARTS: usize = 32;

/// The lines of each comment, in the order of the source. The syntax tree
/// gives the comments, so the text of a string is not a comment.
fn comment_lines(parsed: &ParseResult) -> Vec<CommentLine> {
    let mut scan = CommentScan {
        language: parsed.language,
        restarts: MAX_RESTARTS,
        lines: Vec::new(),
    };
    let mut source = parsed.source.as_slice();
    let mut row = 0;
    let mut restart = scan.read(parsed.root_node(), source, row);
    while let Some(start) = restart {
        row += line_breaks(&source[..start]);
        source = &source[start..];
        let Ok(rest) = Parser::new().parse(source, parsed.language, Path::new("")) else {
            break;
        };
        restart = scan.read(rest.root_node(), source, row);
    }
    // Only the comments of an error are not in the order of the source.
    scan.lines.sort_by_key(|line| line.line);
    scan.lines
}

struct CommentScan {
    language: Language,
    /// The restarts that remain. See `MAX_RESTARTS`.
    restarts: usize,
    lines: Vec<CommentLine>,
}

impl CommentScan {
    /// Adds the comments of the tree of `source`, which starts on `first_row`
    /// of the file. Rows start at 0.
    ///
    /// After an error, the Bash grammar can read a quotation mark as no part
    /// of a string, as in the pattern `--lts=*' '*)` of a `case`. It then
    /// reads the code after it as a string, or as one token to the end of the
    /// file. The result is the start of the next line, from which the caller
    /// must parse the text again.
    fn read(&mut self, root: Node<'_>, source: &[u8], first_row: usize) -> Option<usize> {
        let language = self.language;
        let kinds = get_comment_node_types(language);
        // The code that the grammar did not parse, and the text in it that a
        // node identifies: a comment, a string, or a heredoc.
        let mut errors: Vec<Range<usize>> = Vec::new();
        let mut identified: Vec<Range<usize>> = Vec::new();
        // The end of the tokens before the node, for Bash.
        let mut read_to = 0;
        let mut restart = None;
        let can_restart = language == Language::Bash && root.has_error();
        walk_preorder(root, |node| {
            let kind = node.kind();
            let bytes = node.byte_range();
            let text = &source[bytes.clone()];
            let row = first_row + node.start_position().row;
            let in_error = errors.last().is_some_and(|error| bytes.start < error.end);
            if can_restart && self.restarts > 0 {
                let skipped = source.get(read_to..bytes.start).unwrap_or_default();
                let is_token = node.child_count() == 0;
                // The marks of a string are before `read_to`.
                let is_new = is_token && bytes.start >= read_to && !is_text_kind(kind);
                let lost_quote = skipped.iter().any(|byte| b"'\"".contains(byte))
                    || (is_new && has_open_quote(text));
                let one_token = node.is_error() && is_token;
                let unread = match (lost_quote, one_token) {
                    (true, _) => &source[bytes.start..],
                    (false, true) => text,
                    (false, false) => &[],
                };
                if let Some(end) = unread.iter().position(|byte| *byte == b'\n') {
                    self.restarts -= 1;
                    restart = Some(bytes.start + end + 1);
                    return Walk::Stop;
                }
                let is_read = is_token || is_text_kind(kind);
                read_to = read_to.max(if is_read { bytes.end } else { bytes.start });
            }
            if node.is_error() {
                if !in_error {
                    errors.push(bytes);
                }
                return Walk::Children;
            }
            let mut is_text = true;
            if kinds.contains(&kind) || is_string_statement(&node, language) {
                // Each `///` line of C# is a comment, and one node has all of them.
                self.push(row, text, kind == "documentation_comment");
            } else if kind == "preproc_arg" {
                // The text of a C macro contains the `//` comment after it.
                if let Some(start) = line_comment_start(text) {
                    self.push(row + line_breaks(&text[..start]), &text[start..], false);
                }
            } else if kind == "preproc_else" && language == Language::CSharp {
                // The `#elif` and `#else` branches of C# are one node without children.
                let (mut row, mut read) = (row, 0);
                for comment in comments_of_skipped_text(text) {
                    row += line_breaks(&text[read..comment.start]);
                    read = comment.start;
                    self.push(row, &text[comment], false);
                }
            } else {
                is_text = false;
            }
            if in_error && (is_text || is_text_kind(kind)) {
                identified.push(bytes);
            }
            if is_text {
                Walk::SkipChildren
            } else {
                Walk::Children
            }
        });
        if !errors.is_empty() {
            let source = &source[..restart.unwrap_or(source.len())];
            self.read_errors(source, first_row, &errors, &identified);
        }
        restart
    }

    /// Adds the lines of one comment that starts on the row.
    fn push(&mut self, row: usize, text: &[u8], each_line_starts: bool) {
        let text = String::from_utf8_lossy(text);
        let lines = text.lines().enumerate().map(|(offset, line)| CommentLine {
            line: (row + offset) as u32 + 1,
            text: line.trim().to_string(),
            first: offset == 0 || each_line_starts,
        });
        self.lines.extend(lines);
    }

    /// Adds the comments in the code that the grammar did not parse and that
    /// have no node.
    ///
    /// Such code has no reliable tokens. Thus only a line whose first text is
    /// the delimiter of a comment is a comment: the `--` of `--skip-packages)`
    /// and a `#` in the middle of a line are not. `errors` and `identified`
    /// are in the order of the source, so one pass over the lines is
    /// sufficient.
    fn read_errors(
        &mut self,
        source: &[u8],
        first_row: usize,
        errors: &[Range<usize>],
        identified: &[Range<usize>],
    ) {
        let mut errors = errors.iter().peekable();
        let mut identified = identified.iter().peekable();
        let mut identified_end = 0;
        let mut line_start = 0;
        for (row, line) in source.split(|byte| *byte == b'\n').enumerate() {
            let text = line.trim_ascii_start();
            let start = line_start + line.len() - text.len();
            line_start += line.len() + 1;
            while errors.next_if(|error| error.end <= start).is_some() {}
            while let Some(range) = identified.next_if(|range| range.start <= start) {
                identified_end = identified_end.max(range.end);
            }
            let in_error = errors.peek().is_some_and(|error| error.start <= start);
            if in_error && identified_end <= start && starts_comment(text, self.language) {
                self.push(first_row + row, text, false);
            }
        }
    }
}

/// Whether a quotation mark in the Bash text has no closing mark.
fn has_open_quote(text: &[u8]) -> bool {
    let mut open = None;
    let mut position = 0;
    while position < text.len() {
        match (open, text[position]) {
            // In single quotation marks, a backslash is text.
            (None | Some(b'"'), b'\\') => position += 1,
            (Some(quote), byte) if byte == quote => open = None,
            (None, byte @ (b'"' | b'\'')) => open = Some(byte),
            _ => {}
        }
        position += 1;
    }
    open.is_some()
}

fn line_breaks(text: &[u8]) -> usize {
    text.iter().filter(|byte| **byte == b'\n').count()
}

/// Whether the node has text and not code: a comment, a string, a heredoc, or
/// the text of a template.
fn is_text_kind(kind: &str) -> bool {
    ["comment", "string", "heredoc", "nowdoc", "text"]
        .iter()
        .any(|part| kind.contains(part))
}

/// Whether the text starts with a delimiter of a comment in the language.
fn starts_comment(text: &[u8], language: Language) -> bool {
    let slashes = text.starts_with(b"//") || text.starts_with(b"/*");
    match language {
        Language::Python | Language::Ruby | Language::Bash => text.starts_with(b"#"),
        // `#[` starts an attribute.
        Language::Php => slashes || (text.starts_with(b"#") && !text.starts_with(b"#[")),
        Language::Go
        | Language::Rust
        | Language::TypeScript
        | Language::JavaScript
        | Language::Tsx
        | Language::Jsx
        | Language::Java
        | Language::C
        | Language::Cpp
        | Language::CSharp => slashes,
    }
}

/// The comments in C# text that the grammar does not parse. A `//` in a
/// string or in a character is not a comment.
fn comments_of_skipped_text(text: &[u8]) -> Vec<Range<usize>> {
    let line_end = |from: usize| {
        let length = text[from..].iter().position(|byte| *byte == b'\n');
        length.map_or(text.len(), |length| from + length)
    };
    let mut comments = Vec::new();
    let mut position = 0;
    while position < text.len() {
        let rest = &text[position..];
        position = if rest.starts_with(b"//") {
            let end = line_end(position);
            comments.push(position..end);
            end
        } else if rest.starts_with(b"/*") {
            let close = rest[2..].windows(2).position(|pair| pair == b"*/");
            let end = close.map_or(text.len(), |close| position + close + 4);
            comments.push(position..end);
            end
        } else if rest[0] == b'"' || rest[0] == b'\'' {
            let verbatim = text[..position]
                .iter()
                .rev()
                .take_while(|byte| matches!(byte, b'@' | b'$'))
                .any(|byte| *byte == b'@');
            // A literal without an end is text, such as the apostrophe in
            // the title of a `#region`. It has no effect on the next line.
            literal_length(rest, verbatim)
                .map_or_else(|| line_end(position), |length| position + length)
        } else {
            position + 1
        };
    }
    comments
}

/// The length of the C# string or character at the start of the text.
fn literal_length(text: &[u8], verbatim: bool) -> Option<usize> {
    let quote = text[0];
    let quotes = text.iter().take_while(|byte| **byte == b'"').count();
    let mut position = 1;
    if verbatim {
        // Two quotation marks are one mark in the string.
        while position < text.len() {
            let pair = text.get(position + 1) == Some(&b'"');
            match text[position] {
                b'"' if pair => position += 2,
                b'"' => return Some(position + 1),
                _ => position += 1,
            }
        }
        return None;
    }
    if quotes >= 3 {
        // A raw string ends at the same number of quotation marks.
        position = quotes;
        while position < text.len() {
            let run = text[position..].iter().take_while(|byte| **byte == b'"');
            match run.count() {
                0 => position += 1,
                run if run >= quotes => return Some(position + run),
                run => position += run,
            }
        }
        return None;
    }
    while position < text.len() && text[position] != b'\n' {
        match text[position] {
            b'\\' => position += 2,
            byte if byte == quote => return Some(position + 1),
            _ => position += 1,
        }
    }
    None
}

/// A Python statement that is only a string: a docstring, or a string that
/// the source uses as a comment. The string has no effect.
fn is_string_statement(node: &Node<'_>, language: Language) -> bool {
    language == Language::Python
        && node.kind() == "expression_statement"
        && node.child_count() == 1
        && node.child(0).is_some_and(|child| child.kind() == "string")
}

/// The first `//` in the text of a C macro that is not in a literal.
fn line_comment_start(text: &[u8]) -> Option<usize> {
    let mut quote = None;
    let mut position = 0;
    while position < text.len() {
        match (quote, text[position]) {
            (Some(_), b'\\') => position += 1,
            (Some(open), byte) if byte == open => quote = None,
            (None, byte @ (b'"' | b'\'')) => quote = Some(byte),
            (None, b'/') if text.get(position + 1) == Some(&b'/') => return Some(position),
            _ => {}
        }
        position += 1;
    }
    None
}

/// Markers that are commonly false positives when not at the start of a comment.
const AMBIGUOUS_MARKERS: &[&str] = &[
    "ERROR",
    "NEED",
    "SKIP",
    "FAILS",
    "IMPLEMENT",
    "IGNORE",
    "PENDING",
    "SLOW",
    "UNSAFE",
    "DOC",
    "DOCUMENT",
];

/// Check if a line contains an omen:ignore directive.
///
/// Supports: `omen:ignore`, `omen:ignore-line`, `omen:ignore-satd`.
/// Case-insensitive matching, matching the Go v3 behavior.
fn has_ignore_directive(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("omen:ignore")
}

/// Check if a SATD marker is valid (not a false positive).
///
/// For ambiguous markers like ERROR, NEED, SKIP, we require them to be
/// followed by a colon (e.g., "ERROR:", "SKIP:") to distinguish SATD from omen:ignore
/// normal explanatory comments like "// Skip this step if authenticated".
///
/// Clear markers like TODO, FIXME, HACK, BUG are accepted anywhere. omen:ignore
fn is_valid_satd_marker(line: &str, match_start: usize, marker: &str) -> bool {
    // Clear markers (TODO, FIXME, HACK, BUG, etc.) are always valid omen:ignore
    if !AMBIGUOUS_MARKERS.contains(&marker) {
        return true;
    }

    // For ambiguous markers, require a colon or similar punctuation after the marker
    // This distinguishes "// SKIP: test disabled" from "// Skip this step" omen:ignore
    let match_end = match_start + marker.len();
    if match_end < line.len() {
        let next_char = line[match_end..].chars().next();
        // Accept markers followed by : or - (common SATD patterns)
        if matches!(next_char, Some(':') | Some('-')) {
            return true;
        }
    }

    // Ambiguous markers without punctuation are likely false positives
    false
}

/// The delimiters that start a comment in the language, longest first.
fn comment_prefixes(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Python => &["'''", "\"\"\"", "#"],
        Language::Ruby => &["=begin", "#"],
        Language::Bash => &["#"],
        Language::Php => &["/**", "//", "/*", "#"],
        Language::Rust => &["///", "//!", "//", "/**", "/*!", "/*"],
        _ => &["///", "//", "/**", "/*"],
    }
}

/// Whether the marker is a tag at the start of the comment text: `XXX:`,
/// `UNSAFE(name)`, or an uppercase `XXX` alone. omen:ignore
fn is_tag_at_comment_start(
    comment: &CommentLine,
    found: &regex::Match<'_>,
    lang: Language,
) -> bool {
    let line = comment.text.as_str();
    let text = if comment.first {
        let Some(text) = comment_prefixes(lang)
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
        else {
            return false;
        };
        text
    } else {
        // A line in a block comment can start with `*`.
        line.strip_prefix('*').unwrap_or(line)
    };
    let text = text.trim_start();
    if found.start() != line.len() - text.len() {
        return false;
    }
    // The match span, not the uppercase marker: `\u{17f}` (long s) is two
    // bytes, and its uppercase `S` is one.
    let after = &line[found.end()..];
    let alone = after.is_empty() || after.starts_with([' ', '\t']) || after.starts_with("*/");
    match after.chars().next() {
        Some(':' | '(') => true,
        // `Xxx` and `xxx` are placeholder names, not a tag.
        _ => alone && found.as_str() == "XXX",
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "satd"
    }

    fn description(&self) -> &'static str {
        "Find self-admitted technical debt (TODO/FIXME/HACK comments)"
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let start = Instant::now();

        // Single pass: collect SATD items and LOC simultaneously to avoid double file loading
        // Collect into Vec first for efficient parallel iteration
        let files: Vec<_> = ctx.files.iter().collect();
        let (items, total_loc): (Vec<SatdItem>, usize) = files
            .par_iter()
            .filter_map(|path| {
                let content = ctx.read_file(path).ok()?;
                let language = Language::detect(path)?;
                Some(SourceFile::from_content(*path, language, content))
            })
            .map(|file| {
                let loc = file.lines_of_code();
                let file_items = match Parser::new().parse_source(&file) {
                    Ok(parsed) => {
                        ctx.note_tree(&file.path, &parsed);
                        self.analyze_tree(&file, &parsed)
                    }
                    Err(_) => Vec::new(),
                };
                (file_items, loc)
            })
            .reduce(
                || (Vec::new(), 0),
                |(mut items1, loc1), (items2, loc2)| {
                    items1.extend(items2);
                    (items1, loc1 + loc2)
                },
            );

        // Group by category
        let mut by_category = std::collections::HashMap::new();
        for item in &items {
            *by_category.entry(item.category.clone()).or_insert(0usize) += 1;
        }

        // Calculate weighted density
        let total_weight: f64 = items.iter().map(|i| i.weight).sum();

        let density = if total_loc > 0 {
            total_weight / (total_loc as f64 / 1000.0)
        } else {
            0.0
        };

        let total_items: usize = by_category.values().sum();
        let mut items = items;
        rank_items(&mut items);
        let analysis = Analysis {
            items,
            by_category,
            density,
            summary: AnalysisSummary {
                total_items,
                weighted_count: total_weight,
                density,
            },
        };

        tracing::info!(
            "SATD analysis completed in {:?}: {} items, density {:.2}",
            start.elapsed(),
            analysis.summary.total_items,
            analysis.summary.density
        );

        Ok(analysis)
    }
}

/// Full SATD analysis result.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Analysis {
    /// All SATD items found.
    pub items: Vec<SatdItem>,
    /// Count by category.
    pub by_category: std::collections::HashMap<String, usize>,
    /// Weighted density per 1K LOC.
    pub density: f64,
    /// Summary statistics.
    pub summary: AnalysisSummary,
}

/// A single SATD item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SatdItem {
    /// File path.
    pub file: String,
    /// Line number (1-indexed).
    pub line: u32,
    /// Category (design, defect, requirement, etc.).
    pub category: String,
    /// Severity level.
    pub severity: Severity,
    /// Matched marker (TODO, FIXME, etc.). omen:ignore
    pub marker: String,
    /// Comment text (truncated).
    pub text: String,
    /// Severity weight.
    #[serde(skip)]
    pub weight: f64,
}

/// SATD severity level.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
}

/// Analysis summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    /// Total SATD items.
    pub total_items: usize,
    /// Weighted count.
    pub weighted_count: f64,
    /// Density per 1K LOC.
    pub density: f64,
}

impl Severity {
    /// The name of the severity in the output.
    pub fn name(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    /// The place of the severity in a list: 0 is the most severe.
    fn rank(self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
        }
    }
}

/// Puts the item with the highest severity first. The file and the line
/// break a tie.
fn rank_items(items: &mut [SatdItem]) {
    items.sort_by(|left, right| {
        left.severity
            .rank()
            .cmp(&right.severity.rank())
            .then_with(|| left.file.cmp(&right.file))
            .then_with(|| left.line.cmp(&right.line))
    });
}

/// Convert weight to severity level.
fn severity_from_weight(weight: f64) -> Severity {
    if weight >= 4.0 {
        Severity::Critical
    } else if weight >= 2.0 {
        Severity::High
    } else if weight >= 1.0 {
        Severity::Medium
    } else {
        Severity::Low
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_items_are_in_the_order_of_the_severity_and_then_of_the_place() {
        let item = |file: &str, line: u32, severity: Severity| SatdItem {
            file: file.to_string(),
            line,
            category: "design".to_string(),
            severity,
            marker: "NOTE".to_string(),
            text: String::new(),
            weight: 1.0,
        };
        let mut items = vec![
            item("a.rs", 9, Severity::Low),
            item("b.rs", 2, Severity::Critical),
            item("a.rs", 7, Severity::High),
            item("a.rs", 3, Severity::High),
            item("a.rs", 1, Severity::Medium),
        ];
        rank_items(&mut items);
        let order: Vec<(&str, u32)> = items
            .iter()
            .map(|item| (item.file.as_str(), item.line))
            .collect();
        assert_eq!(
            order,
            [
                ("b.rs", 2),
                ("a.rs", 3),
                ("a.rs", 7),
                ("a.rs", 1),
                ("a.rs", 9)
            ]
        );
    }

    #[test]
    fn test_analyzer_uses_content_source_for_historical_commits() {
        use crate::config::Config;
        use crate::core::{AnalysisContext, Analyzer as _, FileSet, FilesystemSource};
        use std::path::PathBuf;
        use std::sync::Arc;

        let current = tempfile::tempdir().unwrap();
        let historical = tempfile::tempdir().unwrap();
        std::fs::write(
            current.path().join("debt.ts"),
            "export const clean = true;\n",
        )
        .unwrap();
        std::fs::write(
            historical.path().join("debt.ts"),
            "// TODO: historical debt\n",
        )
        .unwrap();
        let files =
            FileSet::from_files(current.path().to_path_buf(), vec![PathBuf::from("debt.ts")]);
        let config = Config::default();
        let source = Arc::new(FilesystemSource::new(historical.path()));
        let ctx =
            AnalysisContext::new(&files, &config, Some(current.path())).with_content_source(source);

        let result = Analyzer::new().analyze(&ctx).unwrap();

        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].file, "debt.ts");
    }
    use crate::core::Language;

    #[test]
    fn test_satd_detection() {
        let analyzer = Analyzer::new();
        let content = b"// TODO: implement this\n// FIXME: broken\nfn main() {}\n".to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].marker, "TODO");
        assert_eq!(items[1].marker, "FIXME");
    }

    #[test]
    fn test_satd_categories() {
        let analyzer = Analyzer::new();
        let content = b"// HACK: workaround\n// VULN: unchecked input\n".to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].category, "design");
        assert_eq!(items[1].category, "security");
    }

    /// The text of each security item of one line in a file of the language.
    fn security_items(lang: Language, line: &str) -> Vec<String> {
        security_items_with(Analyzer::new(), lang, line)
    }

    fn security_items_with(analyzer: Analyzer, lang: Language, line: &str) -> Vec<String> {
        let name = match lang {
            Language::Python => "test.py",
            Language::Ruby => "test.rb",
            Language::Bash => "test.sh",
            Language::Php => "test.php",
            Language::JavaScript => "test.js",
            Language::Go => "test.go",
            Language::Java => "Test.java",
            _ => "test.rs",
        };
        let file = SourceFile::from_content(name, lang, format!("{line}\n").into_bytes());
        analyzer
            .analyze_file(&file)
            .into_iter()
            .filter(|item| item.category == "security" || item.category == "custom")
            .map(|item| item.text)
            .collect()
    }

    /// A security marker is debt only as a tag at the start of the comment.
    #[test]
    fn test_security_marker_as_tag_is_debt_in_each_comment_syntax() {
        let cases = [
            (Language::Go, "// XXX: race on the cache"),
            (Language::Python, "# XXX fix the lock order"),
            (Language::Ruby, "# UNSAFE: no escape of the name"),
            (Language::Bash, "# VULN: the argument is not quoted"),
            (Language::Php, "<?php # XXX(jo): the buffer can overflow"),
            (Language::Java, "/* VULN: the input is not escaped */"),
            (
                Language::Java,
                "/*\n * INSECURE: the token goes over plain HTTP\n */",
            ),
            (Language::Rust, "/// XXX: check the bounds"),
            (Language::Rust, "//! UNSAFE(review): raw pointer"),
            (Language::Rust, "/*! VULN: unchecked input */"),
            (Language::Rust, "/* XXX*/"),
            (Language::Rust, "    // XXX"),
            (Language::Go, "// IN\u{17f}ECURE: plaintext"),
        ];
        let missed: Vec<_> = cases
            .iter()
            .filter(|(lang, line)| security_items(*lang, line).len() != 1)
            .collect();
        assert!(missed.is_empty(), "{missed:?}");
    }

    /// Comments that use a security word to explain the code, and code that
    /// starts with a character of a comment in another language.
    #[test]
    fn test_security_word_in_explanation_is_not_debt() {
        let cases = [
            (Language::Go, "// findLdapSecurityProtocolByName finds security protocol by its name ignoring case."),
            (Language::Python, "# ignore update to refs/pull/xxx/head, so we don't need to output any information"),
            (Language::Go, "/* keep the old \"octicon-xxx\" class name */"),
            (Language::Java, "/*\n * Security settings\n */"),
            (Language::JavaScript, "// 'unsafe-inline' is needed by inline script"),
            (Language::Go, "// Xxx returns the value"),
            (Language::Rust, "/// The security facts of the first resolved symbol."),
            (Language::Rust, "//! It does not say that a change makes the code vulnerable."),
            (Language::Go, "// TODO Make insecure passwords optional for local accounts"),
            (Language::Rust, "// unsafe { *pointer }"),
            (Language::JavaScript, ";unsafe(value);"),
            (Language::JavaScript, "-- UNSAFE: not a comment in JavaScript"),
        ];
        let found: Vec<_> = cases
            .iter()
            .filter(|(lang, line)| !security_items(*lang, line).is_empty())
            .collect();
        assert!(found.is_empty(), "{found:?}");
    }

    fn found_lines(path: &str, code: &str) -> Vec<(u32, String, String)> {
        let language = Language::detect(std::path::Path::new(path)).unwrap();
        Analyzer::new()
            .analyze_file(&SourceFile::from_content(
                path,
                language,
                code.as_bytes().to_vec(),
            ))
            .into_iter()
            .map(|item| (item.line, item.marker, item.text))
            .collect()
    }

    /// The syntax tree gives the comments: a comment after code, each line of
    /// a block comment, and no text of a string, of a directive, or of code.
    #[test]
    fn test_comments_come_from_the_syntax_in_each_language() {
        let c = "/*\n  text\n  TODO: body\n*/\nint f(int *p) {\n  int HACK = 1; // TODO: after\n  int y = 3; /* FIXME: block */\n  *p = HACK;\n  char *s = \"// BUG in a string\";\n  return y;\n}\n";
        let class = "class A {\n  /*\n    TODO: body\n  */\n  int x = 1; // TODO: after\n  String s = \"// BUG in a string\";\n}\n";
        let script = "/*\n  TODO: body\n*/\nfoo(); // TODO: after\nconst s = `\n# BUG in a string\n// FIXME in a string\n`;\n";
        let hash = "x = 1 # TODO: after\ny = \"\n# BUG in a string\n\"\n";
        type Case<'a> = (&'a str, &'a str, &'a [(u32, &'a str)]);
        let cases: &[Case<'_>] = &[
            ("a.c", c, &[(3, "TODO"), (6, "TODO"), (7, "FIXME")]),
            ("a.h", c, &[(3, "TODO"), (6, "TODO"), (7, "FIXME")]),
            ("a.cpp", c, &[(3, "TODO"), (6, "TODO"), (7, "FIXME")]),
            ("A.java", class, &[(3, "TODO"), (5, "TODO")]),
            ("A.cs", class, &[(3, "TODO"), (5, "TODO")]),
            ("a.js", script, &[(2, "TODO"), (4, "TODO")]),
            ("a.jsx", script, &[(2, "TODO"), (4, "TODO")]),
            ("a.ts", script, &[(2, "TODO"), (4, "TODO")]),
            ("a.tsx", script, &[(2, "TODO"), (4, "TODO")]),
            (
                "a.go",
                "package a\n\n/*\n  TODO: body\n*/\nvar x = 1 // TODO: after\nvar s = `\n// BUG in a string\n`\n",
                &[(4, "TODO"), (6, "TODO")],
            ),
            (
                "a.rs",
                "/*\n  TODO: body\n*/\nconst X: u8 = 1; // TODO: after\nconst S: &str = \"\n// BUG in a string\n\";\nfn f() { println!(\n  \"a\", // FIXME: argument\n  1); }\n",
                &[(2, "TODO"), (4, "TODO"), (9, "FIXME")],
            ),
            (
                "a.php",
                "TODO text\n<?php\n/*\n  TODO: body\n*/\n$x = 1; // TODO: after\n$y = 2; # FIXME: after\n$s = \"\n# BUG in a string\n\";\n",
                &[(4, "TODO"), (6, "TODO"), (7, "FIXME")],
            ),
            (
                "a.rb",
                &format!("=begin\nTODO: body\n=end\n{hash}"),
                &[(2, "TODO"), (4, "TODO")],
            ),
            (
                "a.sh",
                "x=1 # TODO: after\ncat <<EOF\n# BUG in a heredoc\nEOF\n",
                &[(1, "TODO")],
            ),
            (
                "a.py",
                "\"\"\"Text.\n\nTODO: docstring\n\"\"\"\nx = 1  # TODO: after\ns = \"\"\"\n# BUG in a string\n\"\"\"\nd = {\"a\": 1}\nd[\"hack\"]\n",
                &[(3, "TODO"), (5, "TODO")],
            ),
        ];
        let mut failures = Vec::new();
        for (path, code, expected) in cases {
            let found = found_lines(path, code);
            let short: Vec<(u32, &str)> = found
                .iter()
                .map(|(line, marker, _)| (*line, marker.as_str()))
                .collect();
            if short != *expected {
                failures.push(format!("{path}: {found:?}, expected {expected:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn test_a_macro_line_is_debt_only_in_its_comment() {
        let code = "#define HACK 1\n#define URL \"http://TODO\"\n#define LIMIT 10 // TODO: raise\n#define LONG 1 + \\\n  2 // FIXME: shorten\n#define SIZE 4 /* BUG: too small */\n";
        for path in ["a.c", "a.cpp"] {
            assert_eq!(
                found_lines(path, code),
                [
                    (3, "TODO".to_string(), "// TODO: raise".to_string()),
                    (5, "FIXME".to_string(), "// FIXME: shorten".to_string()),
                    (6, "BUG".to_string(), "/* BUG: too small */".to_string()),
                ],
                "{path}"
            );
        }
    }

    /// The directive applies to the whole line, and a line with two comments
    /// gives one item.
    fn markers_of(path: &str, code: &str) -> Vec<(u32, String)> {
        found_lines(path, code)
            .into_iter()
            .map(|(line, marker, _)| (line, marker))
            .collect()
    }

    fn marked(expected: &[(u32, &str)]) -> Vec<(u32, String)> {
        expected
            .iter()
            .map(|(line, marker)| (*line, marker.to_string()))
            .collect()
    }

    /// The grammar gives one node for all the `///` lines before a declaration.
    #[test]
    fn test_each_line_of_a_csharp_documentation_comment_is_a_comment() {
        let code = "/// TODO: one line\nclass A {\n  /// <summary>\n  /// TODO: handle null\n  /// XXX: check\n  /// </summary>\n  /// <remarks>HACK: x64 only</remarks>\n  void F() {} // FIXME: rename\n}\n";
        assert_eq!(
            markers_of("A.cs", code),
            marked(&[
                (1, "TODO"),
                (4, "TODO"),
                (5, "XXX"),
                (7, "HACK"),
                (8, "FIXME")
            ])
        );
    }

    /// The grammar gives one node without children for the branches after the
    /// first branch of an `#if`.
    #[test]
    fn test_the_comments_of_each_csharp_preprocessor_branch_are_comments() {
        let code = r##"class A {
#if X // TODO: one
  // TODO: two
#elif Y // TODO: three
  int a; // FIXME: four
  string s = "http://x // TODO"; char c = '"'; // HACK: five
  string p = @"C:\"; // BUG: six
  string q = @"
// TODO: text
"; string r = """
// TODO: text "" too
""";
  /* TODO: seven
     XXX: eight */ int b; /* BUG: nine */
#else
  #region don't // TODO: a title
  /// TODO: ten
#endif
  // TODO: last
}
"##;
        assert_eq!(
            markers_of("A.cs", code),
            marked(&[
                (2, "TODO"),
                (3, "TODO"),
                (4, "TODO"),
                (5, "FIXME"),
                (6, "HACK"),
                (7, "BUG"),
                (13, "TODO"),
                (14, "XXX"),
                (17, "TODO"),
                (19, "TODO"),
            ])
        );
        // C and C++ parse each branch.
        for path in ["a.c", "a.cpp"] {
            let code = "#if X\n// TODO: a\n#elif Y\n// TODO: b\n#else\n// TODO: c\n#endif\n";
            assert_eq!(
                markers_of(path, code),
                marked(&[(2, "TODO"), (4, "TODO"), (6, "TODO")])
            );
        }
    }

    /// `:nodoc:` is a directive of RDoc and `:doc:` is a role of Sphinx.
    #[test]
    fn test_a_documentation_directive_is_not_debt() {
        for (path, code) in [
            ("a.rb", "class A # :nodoc:\n  def a; end # :nodoc:\nend\n"),
            ("a.rb", "# :nodoc: all\nclass A; end\n"),
            ("a.rb", "# :nodoc:\nclass A; end\n# :doc:\n"),
            ("a.c", "static int f(void) /* :nodoc: */ { return 1; }\n"),
            ("a.py", "\"\"\"See :doc:`guide`.\"\"\"\n"),
        ] {
            assert_eq!(markers_of(path, code), [], "{code}");
        }
        assert_eq!(
            markers_of(
                "a.rb",
                "# NODOC write this\n# :nodoc: UNDOCUMENTED\n# :nodoc: TODO: x\n"
            ),
            marked(&[(1, "NODOC"), (2, "UNDOCUMENTED"), (3, "TODO")])
        );
    }

    /// The grammar gives one error node for all the text after this pattern.
    #[test]
    fn test_comments_after_a_bash_pattern_that_does_not_parse() {
        let code = "case \"$t\" in\n  --lts=*' '*) X=1 ;;\n  --skip-todo-packages) Y=1 ;;\nesac\n# TODO: one\necho \"a\n# TODO: text\n\"\ncat <<EOF\n# TODO: text\nEOF\nx=${y#TODO} # not first: TODO\nf() {\n  # FIXME: two\n  echo\n}\n";
        assert_eq!(
            markers_of("a.sh", code),
            marked(&[(5, "TODO"), (12, "TODO"), (14, "FIXME")])
        );
        // The grammar does not parse `a=` before the `case`.
        let code = "for arg do\n  [ \"$arg\" = -- ] && a=\n  case $a,$arg in\n  yes,-x) set -- \"$@\" \"$arg\" ;;\n  *) set -- \"$@\" \"$arg\" ;;\n  esac\ndone\n# TODO: one\necho \"a\"\n# TODO: two\n";
        assert_eq!(
            markers_of("a.sh", code),
            marked(&[(8, "TODO"), (10, "TODO")])
        );
        // The quotation marks of two patterns are not one string, and after the
        // last restart a line that starts with a comment still counts.
        let case = "case \"$t\" in\n  --lts=*' '*) X=1 ;;\nesac\n# TODO: one\n";
        for count in [2, MAX_RESTARTS, MAX_RESTARTS + 1] {
            let expected: Vec<(u32, String)> = (1..=count as u32)
                .map(|n| (n * 4, "TODO".to_string()))
                .collect();
            assert_eq!(markers_of("a.sh", &case.repeat(count)), expected);
        }
    }

    #[test]
    fn test_comments_near_an_error_are_found_one_time_in_each_language() {
        for (path, broken) in [
            ("a.go", "package a\nfunc ( {{ ]\n"),
            ("a.rs", "fn ( {{ ]\n"),
            ("a.py", "def (:: ]\n"),
            ("a.ts", "function ( {{ ]\n"),
            ("a.js", "function ( {{ ]\n"),
            ("a.tsx", "function ( {{ ]\n"),
            ("a.jsx", "function ( {{ ]\n"),
            ("A.java", "class ( {{ ]\n"),
            ("a.c", "int ( {{ ]\n"),
            ("a.cpp", "int ( {{ ]\n"),
            ("A.cs", "class ( {{ ]\n"),
            ("a.rb", "def ( {{ ]\n"),
            ("a.php", "<?php\nfunction ( {{ ]\n"),
            ("a.sh", "if ; ]] fi ) {\n"),
        ] {
            let hash = [".py", ".rb", ".sh"].iter().any(|end| path.ends_with(end));
            let mark = if hash { "#" } else { "//" };
            let call = if path == "a.sh" {
                "f \"TODO\""
            } else {
                "f(\"TODO\")"
            };
            let code = format!("{broken}{mark} TODO: one\n{call} {mark} FIXME: two\n");
            let line = broken.lines().count() as u32 + 1;
            assert_eq!(
                markers_of(path, &code),
                marked(&[(line, "TODO"), (line + 1, "FIXME")]),
                "{path}"
            );
        }
    }

    /// The `#` of a PHP attribute and the `//` in the middle of a line that
    /// does not parse start no comment.
    #[test]
    fn test_only_a_delimiter_at_the_start_of_the_line_is_a_comment_in_an_error() {
        for (text, language, expected) in [
            ("# TODO", Language::Php, true),
            ("#[Todo]", Language::Php, false),
            ("// TODO", Language::Php, true),
            ("/* TODO", Language::Cpp, true),
            ("# TODO", Language::Cpp, false),
            ("// TODO", Language::Python, false),
            ("--todo)", Language::Bash, false),
        ] {
            assert_eq!(
                starts_comment(text.as_bytes(), language),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn test_one_item_for_each_line_with_comments() {
        let code = "f(/* TODO: a */ 1); // FIXME: b\ng(\"omen:ignore\"); // TODO: c\n/* x */ h(); // TODO: d\r\n";
        assert_eq!(
            found_lines("a.js", code),
            [
                (1, "TODO".to_string(), "/* TODO: a */".to_string()),
                (3, "TODO".to_string(), "// TODO: d".to_string()),
            ]
        );
    }

    /// A tag on its own line of a block comment is debt, with or without `*`.
    #[test]
    fn test_security_tag_in_the_body_of_a_block_comment() {
        for body in ["INSECURE: plain HTTP", " * INSECURE: plain HTTP", "XXX"] {
            let code = format!("/*\n{body}\n*/\n");
            assert_eq!(found_lines("a.c", &code).len(), 1, "{body}");
        }
        assert!(found_lines("a.c", "/*\n  the INSECURE: mode\n*/\n").is_empty());
    }

    /// A marker of the configuration is always debt, also in the middle of a
    /// comment.
    #[test]
    fn test_configured_marker_is_debt_at_any_position() {
        let analyzer = Analyzer::new().with_custom_markers(&["VULN".to_string()]);
        let items = security_items_with(analyzer, Language::Go, "// Track VULN separately");
        assert_eq!(items.len(), 1, "{items:?}");
    }

    #[test]
    fn test_custom_marker_changes_detection() {
        let file = SourceFile::from_content(
            std::path::Path::new("test.rs"),
            crate::core::Language::Rust,
            b"// REVISIT: simplify this\n".to_vec(),
        );
        assert!(Analyzer::new().analyze_file(&file).is_empty());
        assert_eq!(
            Analyzer::new()
                .with_custom_markers(&["REVISIT".to_string()])
                .analyze_file(&file)
                .len(),
            1
        );
    }

    #[test]
    fn test_severity_from_weight() {
        assert_eq!(severity_from_weight(4.0), Severity::Critical);
        assert_eq!(severity_from_weight(2.0), Severity::High);
        assert_eq!(severity_from_weight(1.0), Severity::Medium);
        assert_eq!(severity_from_weight(0.25), Severity::Low);
    }

    #[test]
    fn test_satd_false_positives_are_filtered() {
        let analyzer = Analyzer::new();

        // These should NOT trigger SATD detection - they're explanatory comments
        let false_positive_content = b"\
// Handles all other unknown errors\n\
# We need to validate input before processing\n\
// Skip this step if already authenticated\n\
fn main() {}\n\
"
        .to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, false_positive_content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(
            items.len(),
            0,
            "Should not detect SATD in explanatory comments, found: {:?}",
            items
                .iter()
                .map(|i| (&i.text, &i.marker))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_satd_true_positives_with_markers_at_start() {
        let analyzer = Analyzer::new();

        // These SHOULD trigger SATD detection - markers at start of comment
        let true_positive_content = [
            b"// TODO: implement this feature\n" as &[u8],
            b"// FIXME: broken authentication\n",
            b"// ERROR: this needs fixing\n",
            b"// NEED: add validation\n",
            b"// SKIP: until API is ready\n",
            b"fn main() {}\n",
        ]
        .concat();
        let file = SourceFile::from_content("test.rs", Language::Rust, true_positive_content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(
            items.len(),
            5,
            "Should detect all 5 SATD markers at start of comment, found: {:?}",
            items
                .iter()
                .map(|i| (&i.text, &i.marker))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_documentation_debt_detection() {
        let analyzer = Analyzer::new();
        let content = b"// DOC: needs API documentation\nfn main() {}\n".to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].category, "documentation");
        assert_eq!(items[0].marker, "DOC");
    }

    #[test]
    fn test_undocumented_marker() {
        let analyzer = Analyzer::new();
        let content = b"// UNDOCUMENTED: public interface\nfn main() {}\n".to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].category, "documentation");
        assert_eq!(items[0].marker, "UNDOCUMENTED");
    }

    #[test]
    fn test_documentation_markers_require_punctuation() {
        let analyzer = Analyzer::new();

        // "DOC" and "DOCUMENT" without colon should not trigger (ambiguous)
        let false_positive_content =
            b"// See the documentation for details\n// Document this later\n".to_vec();
        let file = SourceFile::from_content("test.rs", Language::Rust, false_positive_content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(
            items.len(),
            0,
            "Should not detect documentation markers in prose, found: {:?}",
            items
                .iter()
                .map(|i| (&i.text, &i.marker))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_all_documentation_markers() {
        let analyzer = Analyzer::new();
        let content = [
            b"// DOC: add API docs\n" as &[u8],
            b"// UNDOCUMENTED public function\n",
            b"// DOCUMENT: this module\n",
            b"// NODOC for internal use\n",
            b"// UNDOC: missing docs\n",
            b"fn main() {}\n",
        ]
        .concat();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        // DOC and DOCUMENT require colon (ambiguous markers)
        // UNDOCUMENTED, NODOC, UNDOC are unambiguous omen:ignore
        assert_eq!(
            items.len(),
            5,
            "Should detect all documentation markers, found: {:?}",
            items
                .iter()
                .map(|i| (&i.text, &i.marker))
                .collect::<Vec<_>>()
        );
        for item in &items {
            assert_eq!(item.category, "documentation");
        }
    }

    #[test]
    fn test_ignore_directive_suppresses_detection() {
        let analyzer = Analyzer::new();
        let content = [
            b"// TODO: real debt\n" as &[u8],
            b"// TODO: false positive omen:ignore\n",
            b"// FIXME: also ignored omen:ignore-satd\n",
            b"// HACK: case insensitive OMEN:IGNORE\n",
            b"fn main() {}\n",
        ]
        .concat();
        let file = SourceFile::from_content("test.rs", Language::Rust, content);

        let items = analyzer.analyze_file(&file);
        assert_eq!(
            items.len(),
            1,
            "Only the line without omen:ignore should be detected"
        );
        assert_eq!(items[0].marker, "TODO");
        assert!(items[0].text.contains("real debt"));
    }

    #[test]
    fn test_has_ignore_directive() {
        assert!(has_ignore_directive("// TODO: false positive omen:ignore"));
        assert!(has_ignore_directive("// FIXME: not debt omen:ignore-satd"));
        assert!(has_ignore_directive("// BUG fix detection OMEN:IGNORE"));
        assert!(has_ignore_directive("// omen:ignore-line"));
        assert!(!has_ignore_directive("// TODO: real debt"));
        assert!(!has_ignore_directive("// normal comment"));
    }
}
