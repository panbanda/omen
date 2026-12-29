//! The SARIF 2.1.0 format.
//!
//! A result is a finding: a row of a list in `FINDING_LISTS`, or a mutant that
//! survived. Each result has the location of its own row. The other data of a
//! report, for example a symbol or a metric, is not a finding.

use std::io::Write;

use serde_json::{json, Map, Value};

use crate::core::Result;

/// A finding of a list, from one row. The value is `None` for a row that is
/// not a finding.
type ReadRow = fn(&Map<String, Value>) -> Vec<Finding>;

/// The lists of the reports that hold findings, by their keys.
const FINDING_LISTS: [(&str, ReadRow); 10] = [
    ("items", located_row),
    ("stubs", stub_row),
    ("violations", located_row),
    ("results", located_row),
    ("types", located_row),
    ("classes", class_row),
    ("clones", clone_row),
    ("smells", smell_row),
    ("flags", flag_row),
    ("sinks", sink_row),
];

struct Finding {
    file: String,
    /// The value is `None` for a finding in a full file.
    line: Option<u64>,
    level: &'static str,
    message: String,
    /// The other side of a clone.
    related: Option<(String, u64)>,
}

/// The findings of a report, or `None` for a report without findings.
fn findings_of(report: &Value) -> Option<Vec<Finding>> {
    if let Some(sections) = report.get("analyzers").and_then(Value::as_array) {
        return Some(
            sections
                .iter()
                .filter_map(|section| findings_of(section.get("result")?))
                .flatten()
                .collect(),
        );
    }
    let mut findings = None;
    for (key, read) in FINDING_LISTS {
        if let Some(rows) = report.get(key).and_then(Value::as_array) {
            findings
                .get_or_insert_with(Vec::new)
                .extend(rows.iter().filter_map(Value::as_object).flat_map(read));
        }
    }
    if report.pointer("/summary/mutation_score").is_some() {
        let files = report["files"].as_array().into_iter().flatten();
        findings
            .get_or_insert_with(Vec::new)
            .extend(files.flat_map(survived_mutants));
    }
    findings
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn number(row: &Map<String, Value>, key: &str) -> Option<u64> {
    row.get(key).and_then(Value::as_u64)
}

fn level_of(severity: Option<&str>) -> &'static str {
    match severity.map(str::to_ascii_lowercase).as_deref() {
        Some("critical" | "high") => "error",
        Some("low" | "info" | "note") => "note",
        _ => "warning",
    }
}

fn located_row(row: &Map<String, Value>) -> Vec<Finding> {
    let Some(file) = text(row, "file") else {
        return Vec::new();
    };
    // A row of `deadcode` has the name and the reason.
    let message = match (text(row, "name"), text(row, "reason")) {
        (Some(name), Some(reason)) => format!("{name}: {reason}"),
        _ => ["text", "message", "reason", "name", "symbol_name", "marker"]
            .iter()
            .find_map(|key| text(row, key))
            .unwrap_or("Omen finding")
            .to_string(),
    };
    vec![Finding {
        file: file.to_string(),
        line: number(row, "line").or_else(|| number(row, "start_line")),
        level: level_of(text(row, "severity")),
        message,
        related: None,
    }]
}

fn stub_row(row: &Map<String, Value>) -> Vec<Finding> {
    let category = text(row, "category").unwrap_or("stub").replace('_', " ");
    let snippet = text(row, "snippet").unwrap_or_default();
    let mut findings = located_row(row);
    for finding in &mut findings {
        finding.message = format!("Incomplete code ({category}): {snippet}");
    }
    findings
}

/// A class is a finding only if it has a violation.
fn class_row(row: &Map<String, Value>) -> Vec<Finding> {
    let violations: Vec<&str> = row
        .get("violations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if violations.is_empty() {
        return Vec::new();
    }
    let name = text(row, "class_name").unwrap_or_default();
    let mut findings = located_row(row);
    for finding in &mut findings {
        finding.message = format!("{name}: {}", violations.join("; "));
    }
    findings
}

fn clone_row(row: &Map<String, Value>) -> Vec<Finding> {
    let side = |file: &str, line: &str| Some((text(row, file)?.to_string(), number(row, line)?));
    let (Some((file, line)), Some(related)) = (
        side("file_a", "start_line_a"),
        side("file_b", "start_line_b"),
    ) else {
        return Vec::new();
    };
    let similarity = row
        .get("similarity")
        .and_then(Value::as_f64)
        .unwrap_or_default();
    vec![Finding {
        file,
        line: Some(line),
        level: "warning",
        message: format!(
            "The code is a clone of {}:{} (similarity {:.0}%).",
            related.0,
            related.1,
            similarity * 100.0
        ),
        related: Some(related),
    }]
}

/// A smell is a finding in each of its components.
fn smell_row(row: &Map<String, Value>) -> Vec<Finding> {
    row.get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|component| Finding {
            file: component.to_string(),
            line: None,
            level: level_of(text(row, "severity")),
            message: text(row, "description")
                .unwrap_or("Architectural smell")
                .to_string(),
            related: None,
        })
        .collect()
}

/// A flag is a finding in each place that reads it.
fn flag_row(row: &Map<String, Value>) -> Vec<Finding> {
    let key = text(row, "key").unwrap_or_default();
    let stale = row.get("stale").and_then(Value::as_bool).unwrap_or(false);
    let (level, message) = if stale {
        ("warning", format!("The feature flag `{key}` is stale."))
    } else {
        ("note", format!("The code reads the feature flag `{key}`."))
    };
    row.get("references")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(located_row)
        .map(|finding| Finding {
            level,
            message: message.clone(),
            ..finding
        })
        .collect()
}

/// A sink of the security section of `all`. The command `security` has its own
/// writer, with a rule for each category.
fn sink_row(row: &Map<String, Value>) -> Vec<Finding> {
    let mut findings = located_row(row);
    for finding in &mut findings {
        finding.line = row
            .get("range")
            .and_then(|range| range.get("start_line"))
            .and_then(Value::as_u64);
        finding.level = match text(row, "basis") {
            Some("name_only") => "note",
            _ => "warning",
        };
        finding.message = format!(
            "A {} sink exists: {}.",
            text(row, "category").unwrap_or("security"),
            text(row, "callee_text").unwrap_or_default()
        );
    }
    findings
}

fn survived_mutants(file: &Value) -> Vec<Finding> {
    let name = file["file"].as_str().unwrap_or_default();
    file["mutants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|mutant| {
            mutant["status"]
                .as_str()
                .is_some_and(|status| status.eq_ignore_ascii_case("survived"))
        })
        .map(|mutant| Finding {
            file: name.to_string(),
            line: mutant["mutant"]["line"].as_u64(),
            level: "warning",
            message: format!(
                "No test finds this mutant: {}",
                mutant["mutant"]["description"].as_str().unwrap_or_default()
            ),
            related: None,
        })
        .collect()
}

/// A path as a URI reference: `/` between the segments, and a percent code for
/// each byte that a segment cannot have.
pub fn uri_of(path: &str) -> String {
    use std::fmt::Write as _;
    #[cfg(windows)]
    let path = &path.replace('\\', "/");
    let mut uri = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                uri.push(char::from(byte));
            }
            _ => {
                let _ = write!(uri, "%{byte:02X}");
            }
        }
    }
    uri
}

fn location(file: &str, line: Option<u64>) -> Value {
    let mut place = json!({"artifactLocation": {"uri": uri_of(file)}});
    if let Some(line) = line {
        place["region"] = json!({"startLine": line.max(1)});
    }
    json!({"physicalLocation": place})
}

pub(super) fn write<W: Write>(report: &Value, writer: &mut W) -> Result<()> {
    let findings = findings_of(report).unwrap_or_else(|| {
        eprintln!("Note: this command has no findings, so the SARIF report has no results.");
        Vec::new()
    });
    let results: Vec<Value> = findings
        .into_iter()
        .map(|finding| {
            let mut result = json!({
                "ruleId": "omen.finding",
                "level": finding.level,
                "message": {"text": finding.message},
                "locations": [location(&finding.file, finding.line)],
            });
            if let Some((file, line)) = &finding.related {
                result["relatedLocations"] = json!([location(file, Some(*line))]);
            }
            result
        })
        .collect();

    let sarif = json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [{
            "tool": {
                "driver": {
                    "name": "omen",
                    "informationUri": "https://github.com/panbanda/omen",
                    "rules": [{
                        "id": "omen.finding",
                        "name": "Omen finding",
                        "shortDescription": {"text": "Omen code analysis finding"},
                        "helpUri": "https://github.com/panbanda/omen"
                    }]
                }
            },
            "results": results
        }]
    });
    super::format_json(&sarif, writer)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file, the line, the level, and the message of each result.
    fn results(report: &Value) -> Vec<(String, Option<u64>, String, String)> {
        let mut out = Vec::new();
        write(report, &mut out).unwrap();
        let sarif: Value = serde_json::from_slice(&out).unwrap();
        sarif["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| {
                let place = &result["locations"][0]["physicalLocation"];
                (
                    place["artifactLocation"]["uri"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                    place["region"]["startLine"].as_u64(),
                    result["level"].as_str().unwrap().to_string(),
                    result["message"]["text"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn row(
        file: &str,
        line: Option<u64>,
        level: &str,
        message: &str,
    ) -> (String, Option<u64>, String, String) {
        (file.into(), line, level.into(), message.into())
    }

    #[test]
    fn a_nested_object_is_not_a_finding() {
        let report = json!({
            "items": [{
                "file": "a.rs", "line": 3, "text": "TODO: x", "severity": "low",
                "metrics": {"line": 9}, "parts": [{"name": "p"}],
            }],
            "summary": {"file": "a.rs"},
        });
        assert_eq!(results(&report), [row("a.rs", Some(3), "note", "TODO: x")]);
    }

    #[test]
    fn a_report_without_findings_has_no_results() {
        for report in [
            json!({"files": [{"file": "a.rs", "functions": [{"name": "f", "start_line": 1}]}]}),
            json!({"name": "f", "file": "a.rs", "line": 1, "callers": [{"file": "b.rs"}]}),
        ] {
            assert_eq!(results(&report), []);
        }
    }

    #[test]
    fn each_list_gives_the_place_of_its_rows() {
        let report = json!({"analyzers": [
            {"analyzer": "deadcode", "result": {"items": [
                {"name": "f", "reason": "no caller", "file": "d.rs", "line": 2}]}},
            {"analyzer": "stubs", "result": {"stubs": [
                {"file": "s.rs", "line": 4, "category": "empty_body", "severity": "High",
                 "snippet": "fn f() {}"}]}},
            {"analyzer": "cohesion", "result": {"classes": [
                {"class_name": "Good", "file": "c.rs", "start_line": 1, "violations": []},
                {"class_name": "Bad", "file": "c.rs", "start_line": 9,
                 "violations": ["LCOM 3 exceeds threshold 1"]}]}},
            {"analyzer": "clones", "result": {"clones": [
                {"file_a": "a.rs", "start_line_a": 1, "file_b": "b.rs", "start_line_b": 7,
                 "similarity": 0.95}]}},
            {"analyzer": "smells", "result": {
                "components": [{"id": "x.rs", "name": "x.rs"}],
                "smells": [{"severity": "Critical", "components": ["x.rs", "y.rs"],
                            "description": "A cycle", "metrics": {"cycle_length": 2}}]}},
            {"analyzer": "flags", "result": {"flags": [
                {"key": "old", "stale": true, "references": [{"file": "f.rs", "line": 5}]},
                {"key": "new", "stale": false, "references": [{"file": "f.rs", "line": 6}]}]}},
            {"analyzer": "security", "result": {"sinks": [
                {"file": "e.py", "category": "code_evaluation", "callee_text": "eval",
                 "basis": "name_only", "range": {"start_line": 8}}]}},
            {"analyzer": "churn", "result": {"files": [{"file": "a.rs", "commits": 3}]}},
            {"analyzer": "changes", "error": "no repository"},
        ]});
        assert_eq!(
            results(&report),
            [
                row("d.rs", Some(2), "warning", "f: no caller"),
                row(
                    "s.rs",
                    Some(4),
                    "error",
                    "Incomplete code (empty body): fn f() {}"
                ),
                row(
                    "c.rs",
                    Some(9),
                    "warning",
                    "Bad: LCOM 3 exceeds threshold 1"
                ),
                row(
                    "a.rs",
                    Some(1),
                    "warning",
                    "The code is a clone of b.rs:7 (similarity 95%)."
                ),
                row("x.rs", None, "error", "A cycle"),
                row("y.rs", None, "error", "A cycle"),
                row(
                    "f.rs",
                    Some(5),
                    "warning",
                    "The feature flag `old` is stale."
                ),
                row(
                    "f.rs",
                    Some(6),
                    "note",
                    "The code reads the feature flag `new`."
                ),
                row(
                    "e.py",
                    Some(8),
                    "note",
                    "A code_evaluation sink exists: eval."
                ),
            ]
        );
    }

    #[test]
    fn a_mutant_that_survived_is_a_finding() {
        let mutant = |status: &str, line: u32| json!({"status": status, "mutant": {"line": line, "description": "1 to 0"}});
        let report = json!({
            "summary": {"mutation_score": 0.5},
            "files": [{"file": "m.rs", "mutants": [mutant("Killed", 1), mutant("Survived", 2)]}],
        });
        assert_eq!(
            results(&report),
            [row(
                "m.rs",
                Some(2),
                "warning",
                "No test finds this mutant: 1 to 0"
            )]
        );
    }

    #[test]
    fn a_path_becomes_a_uri_reference() {
        assert_eq!(uri_of("src/lib.rs"), "src/lib.rs");
        assert_eq!(uri_of("my dir/b c%.py"), "my%20dir/b%20c%25.py");
        assert_eq!(uri_of("a:b/\u{e9}#?.py"), "a%3Ab/%C3%A9%23%3F.py");
    }
}
