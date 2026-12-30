//! The SARIF 2.1.0 format.
//!
//! A result is a finding: a row of a list in `FINDING_LISTS`. Each result has
//! the location of its own row, and a rule for the kind of the finding. The
//! other data of a report, for example a symbol or a metric, is not a finding.
//!
//! To give the findings of a new command, add one entry to `FINDING_LISTS`.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;

use serde_json::{json, Map, Value};

use crate::core::Result;
use crate::index::security::SinkCategory;

/// The findings of one row of a list. A row that is not a finding gives none.
type ReadRow = fn(&Map<String, Value>) -> Vec<Finding>;

/// One list of findings and its rule.
struct FindingList {
    /// A JSON pointer that only the report of this command has. Two commands
    /// can have a list with the same name.
    report: &'static str,
    /// The JSON pointer to the list.
    list: &'static str,
    /// The rule id. A finding with a kind has the rule id `<rule>.<kind>`.
    rule: &'static str,
    /// What the rule finds. The kind follows this text.
    about: &'static str,
    /// The key of a row that gives the kind of the finding.
    kind: Option<&'static str>,
    read: ReadRow,
}

/// The rule of the sinks. The command `security` has its own writer.
pub const SECURITY_RULE: &str = "omen.security";
const SATD_RULE: &str = "omen.satd";
const STUB_RULE: &str = "omen.stub";

/// The lists of the reports that hold findings. When two entries have the same
/// list, the first entry whose `report` is present reads it.
const FINDING_LISTS: &[FindingList] = &[
    FindingList {
        report: "/weak_tests",
        list: "/weak_tests",
        rule: "omen.weak_tests",
        about: "A disabled or ineffective test",
        kind: Some("kind"),
        read: located_row,
    },
    FindingList {
        report: "/by_category",
        list: "/items",
        rule: SATD_RULE,
        about: "A comment that admits technical debt",
        kind: Some("category"),
        read: located_row,
    },
    FindingList {
        report: "/summary/by_kind",
        list: "/items",
        rule: "omen.deadcode",
        about: "A definition that no code uses",
        kind: Some("kind"),
        read: located_row,
    },
    FindingList {
        report: "/items",
        list: "/items",
        rule: "omen.finding",
        about: "A finding of omen",
        kind: None,
        read: located_row,
    },
    FindingList {
        report: "/stubs",
        list: "/stubs",
        rule: STUB_RULE,
        about: "Code that is not complete",
        kind: Some("category"),
        read: stub_row,
    },
    FindingList {
        report: "/violations",
        list: "/violations",
        rule: "omen.complexity",
        about: "A function above a complexity limit",
        kind: None,
        read: located_row,
    },
    FindingList {
        report: "/results",
        list: "/results",
        rule: "omen.search",
        about: "A symbol that agrees with a search query",
        kind: None,
        read: located_row,
    },
    FindingList {
        report: "/types",
        list: "/types",
        rule: "omen.search",
        about: "A symbol that agrees with a search query",
        kind: None,
        read: located_row,
    },
    FindingList {
        report: "/classes",
        list: "/classes",
        rule: "omen.cohesion",
        about: "A class above a limit of the CK metrics",
        kind: None,
        read: class_row,
    },
    FindingList {
        report: "/clones",
        list: "/clones",
        rule: "omen.clone",
        about: "Code that is a clone of different code",
        kind: None,
        read: clone_row,
    },
    FindingList {
        report: "/smells",
        list: "/smells",
        rule: "omen.smell",
        about: "An architectural smell",
        kind: Some("smell_type"),
        read: smell_row,
    },
    FindingList {
        report: "/flags",
        list: "/flags",
        rule: "omen.flag",
        about: "A place that reads a feature flag",
        kind: None,
        read: flag_row,
    },
    FindingList {
        report: "/sinks",
        list: "/sinks",
        rule: SECURITY_RULE,
        about: "A call, a member, or a literal that is a sink",
        kind: Some("category"),
        read: sink_row,
    },
    FindingList {
        report: "/average_grade",
        list: "/files",
        rule: "omen.tdg",
        about: "A critical defect that makes the TDG score of the file 0",
        kind: None,
        read: critical_defects,
    },
    FindingList {
        report: "/summary/mutation_score",
        list: "/files",
        rule: "omen.mutant",
        about: "A mutant that no test finds",
        kind: None,
        read: survived_mutants,
    },
    // The two lists of `diff`.
    FindingList {
        report: "/new_findings",
        list: "/new_findings",
        rule: "omen.finding",
        about: "A finding of omen",
        kind: None,
        read: new_finding,
    },
    FindingList {
        report: "/security/sinks_added",
        list: "/security/sinks_added",
        rule: SECURITY_RULE,
        about: "A call, a member, or a literal that is a sink",
        kind: Some("category"),
        read: sink_row,
    },
];

struct Finding {
    /// The rule of a different list, for a list with more than one rule. The
    /// value is `None` for the rule of the list itself.
    rule: Option<&'static str>,
    /// The kind of the finding. When the value is `None`, the key `kind` of
    /// the list gives it.
    kind: Option<String>,
    file: String,
    /// The value is `None` for a finding in a full file.
    line: Option<u64>,
    level: &'static str,
    message: String,
    /// The other side of a clone.
    related: Option<(String, u64)>,
}

/// The findings of a report, or `None` for a report without findings. Each
/// finding has its rule.
fn findings_of(report: &Value) -> Option<Vec<Finding>> {
    if let Some(sections) = report.get("analyzers").and_then(Value::as_array) {
        let mut findings: Vec<Finding> = Vec::new();
        // `tdg` and `security` both find an `eval` call. One place has one
        // result for one rule, from the first section that has it.
        let mut known: HashSet<(String, String, Option<u64>)> = HashSet::new();
        for section in sections {
            let found = section
                .get("result")
                .and_then(findings_of)
                .unwrap_or_default();
            let place = |finding: &Finding| {
                (
                    rule_id(finding.rule.unwrap_or_default(), finding.kind.as_deref()),
                    finding.file.clone(),
                    finding.line,
                )
            };
            let places: Vec<_> = found.iter().map(place).collect();
            findings.extend(
                found
                    .into_iter()
                    .zip(&places)
                    .filter(|(_, place)| !known.contains(*place))
                    .map(|(finding, _)| finding),
            );
            known.extend(places);
        }
        return Some(findings);
    }
    let mut findings = None;
    let mut read = HashSet::new();
    for entry in FINDING_LISTS {
        if report.pointer(entry.report).is_none() || read.contains(entry.list) {
            continue;
        }
        let Some(rows) = report.pointer(entry.list).and_then(Value::as_array) else {
            continue;
        };
        read.insert(entry.list);
        let findings = findings.get_or_insert_with(Vec::new);
        for row in rows.iter().filter_map(Value::as_object) {
            let kind = entry.kind.and_then(|key| text(row, key));
            findings.extend((entry.read)(row).into_iter().map(|finding| Finding {
                rule: finding.rule.or(Some(entry.rule)),
                kind: finding.kind.or_else(|| kind.map(str::to_string)),
                ..finding
            }));
        }
    }
    findings
}

/// The id of a rule. The kind is in lowercase with `_` between its words.
fn rule_id(rule: &str, kind: Option<&str>) -> String {
    let mut id = rule.to_string();
    let Some(kind) = kind else {
        return id;
    };
    id.push('.');
    let mut after_lowercase = false;
    for character in kind.chars() {
        if character.is_uppercase() && after_lowercase {
            id.push('_');
        }
        after_lowercase = character.is_lowercase() || character.is_numeric();
        if character.is_alphanumeric() {
            id.extend(character.to_lowercase());
        } else {
            id.push('_');
        }
    }
    id
}

/// The rule object for a rule of `FINDING_LISTS` and a kind of finding.
pub fn rule(rule: &str, kind: Option<&str>) -> Value {
    let id = rule_id(rule, kind);
    let about = FINDING_LISTS
        .iter()
        .find(|entry| entry.rule == rule)
        .map_or("A finding of omen", |entry| entry.about);
    let description = match id
        .strip_prefix(rule)
        .and_then(|kind| kind.strip_prefix('.'))
    {
        Some(kind) => format!("{about}: {}.", kind.replace('_', " ")),
        None => format!("{about}."),
    };
    let mut object = json!({
        "id": id,
        "name": id.strip_prefix("omen.").unwrap_or(&id),
        "shortDescription": {"text": description},
        "helpUri": "https://github.com/panbanda/omen",
    });
    let category = SinkCategory::ALL
        .into_iter()
        .find(|category| rule == SECURITY_RULE && Some(category.name()) == kind);
    if let Some(category) = category {
        object["properties"] = json!({"cwe": format!("CWE-{}", category.cwe())});
    }
    object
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
        rule: None,
        kind: None,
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
        rule: None,
        kind: None,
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
            rule: None,
            kind: None,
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

/// A sink of the security section of `all`, or a sink that `diff` finds in the
/// head and not in the base.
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

/// The critical defects of one file of `tdg`. A defect that is a sink has the
/// rule that the command `security` gives it.
fn critical_defects(row: &Map<String, Value>) -> Vec<Finding> {
    let file = text(row, "file").unwrap_or_default();
    row.get("critical_defects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|defect| {
            let kind = text(defect, "kind").unwrap_or_default();
            let is_sink = SinkCategory::ALL
                .iter()
                .any(|category| category.name() == kind);
            Finding {
                rule: is_sink.then_some(SECURITY_RULE),
                kind: Some(kind.to_string()),
                file: file.to_string(),
                line: number(defect, "line"),
                level: "warning",
                message: format!(
                    "Critical defect ({}), thus the TDG score of the file is 0: {}",
                    kind.replace('_', " "),
                    text(defect, "text").unwrap_or_default()
                ),
                related: None,
            }
        })
        .collect()
}

/// A stub or a debt comment that `diff` finds in the head and not in the base.
fn new_finding(row: &Map<String, Value>) -> Vec<Finding> {
    let detail = text(row, "detail").unwrap_or_default();
    let (rule, message) = if text(row, "kind") == Some("stub") {
        let category = text(row, "category").unwrap_or("stub").replace('_', " ");
        (STUB_RULE, format!("Incomplete code ({category}): {detail}"))
    } else if text(row, "kind") == Some("complexity") {
        ("omen.complexity", detail.to_string())
    } else {
        (SATD_RULE, detail.to_string())
    };
    let mut findings = located_row(row);
    for finding in &mut findings {
        finding.rule = Some(rule);
        if rule != "omen.complexity" {
            finding.kind = text(row, "category").map(str::to_string);
        }
        finding.message.clone_from(&message);
    }
    findings
}

fn survived_mutants(file: &Map<String, Value>) -> Vec<Finding> {
    let name = text(file, "file").unwrap_or_default();
    file.get("mutants")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|mutant| {
            mutant["status"]
                .as_str()
                .is_some_and(|status| status.eq_ignore_ascii_case("survived"))
        })
        .map(|mutant| Finding {
            rule: None,
            kind: None,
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
    // Only the rules of the findings, in the order of their ids.
    let mut rules: BTreeMap<String, Value> = BTreeMap::new();
    let results: Vec<Value> = findings
        .into_iter()
        .map(|finding| {
            let (name, kind) = (finding.rule.unwrap_or_default(), finding.kind.as_deref());
            let id = rule_id(name, kind);
            rules.entry(id.clone()).or_insert_with(|| rule(name, kind));
            let mut result = json!({
                "ruleId": id,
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
                    "version": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://github.com/panbanda/omen",
                    "rules": rules.into_values().collect::<Vec<_>>()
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

    /// The rule id of each result. The report has each of these rules one time
    /// and no other rule, in the order of the ids.
    fn rule_ids(report: &Value) -> Vec<String> {
        let mut out = Vec::new();
        write(report, &mut out).unwrap();
        let sarif: Value = serde_json::from_slice(&out).unwrap();
        let run = &sarif["runs"][0];
        let ids: Vec<String> = run["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| result["ruleId"].as_str().unwrap().to_string())
            .collect();
        let rules = run["tool"]["driver"]["rules"].as_array().unwrap();
        let mut expected = ids.clone();
        expected.sort();
        expected.dedup();
        let known: Vec<&str> = rules
            .iter()
            .map(|rule| rule["id"].as_str().unwrap())
            .collect();
        assert_eq!(known, expected);
        for rule in rules {
            let text = rule["shortDescription"]["text"].as_str().unwrap();
            assert!(text.len() > 10 && text.ends_with('.'), "{text}");
        }
        ids
    }

    #[test]
    fn each_kind_of_finding_has_its_rule() {
        let place = |row: Value| -> Value {
            let mut row = row;
            row["file"] = json!("a.rs");
            row["line"] = json!(1);
            row
        };
        let cases = [
            (
                json!({"new_findings":[place(json!({"kind":"complexity","category":"complexity","detail":"growth"}))]}),
                "omen.complexity",
            ),
            (
                json!({"weak_tests": [place(json!({"kind":"tautology"}))]}),
                "omen.weak_tests.tautology",
            ),
            (
                json!({"by_category": {}, "items": [place(json!({"category": "design"}))]}),
                "omen.satd.design",
            ),
            (
                json!({"summary": {"by_kind": {}}, "items": [place(json!({"kind": "function"}))]}),
                "omen.deadcode.function",
            ),
            (json!({"items": [place(json!({}))]}), "omen.finding"),
            (
                json!({"by_category": {}, "stubs": [place(json!({"category": "empty_body"}))]}),
                "omen.stub.empty_body",
            ),
            (json!({"violations": [place(json!({}))]}), "omen.complexity"),
            (json!({"results": [place(json!({}))]}), "omen.search"),
            (json!({"types": [place(json!({}))]}), "omen.search"),
            (
                json!({"classes": [place(json!({"violations": ["LCOM"]}))]}),
                "omen.cohesion",
            ),
            (
                json!({"clones": [{"file_a": "a.rs", "start_line_a": 1,
                                   "file_b": "b.rs", "start_line_b": 1}]}),
                "omen.clone",
            ),
            (
                json!({"smells": [{"smell_type": "CyclicDependency", "components": ["a.rs"]}]}),
                "omen.smell.cyclic_dependency",
            ),
            (
                json!({"flags": [{"key": "k", "references": [place(json!({}))]}]}),
                "omen.flag",
            ),
            (
                json!({"sinks": [place(json!({"category": "weak_hash"}))]}),
                "omen.security.weak_hash",
            ),
            (
                json!({"summary": {"mutation_score": 0.0}, "files": [
                    {"file": "a.rs", "mutants": [{"status": "Survived", "mutant": {"line": 1}}]}]}),
                "omen.mutant",
            ),
            (
                json!({"average_grade": "F", "files": [
                    {"file": "a.rs", "critical_defects": [
                        {"line": 1, "kind": "unwrap", "text": "x.unwrap()"}]}]}),
                "omen.tdg.unwrap",
            ),
            (
                json!({"new_findings": [
                    place(json!({"kind": "stub", "category": "elision", "detail": "..."}))]}),
                "omen.stub.elision",
            ),
            (
                json!({"new_findings": [
                    place(json!({"kind": "satd", "category": "defect", "detail": "FIXME"}))]}),
                "omen.satd.defect",
            ),
            (
                json!({"security": {"sinks_added": [
                    place(json!({"category": "code_evaluation"}))]}}),
                "omen.security.code_evaluation",
            ),
        ];
        for (report, expected) in &cases {
            assert_eq!(rule_ids(report), [*expected], "{report}");
        }
        // Each list has a case, thus a new list needs a case too.
        assert_eq!(cases.len(), FINDING_LISTS.len() + 2);
    }

    #[test]
    fn a_rule_of_a_sink_has_its_cwe() {
        let object = rule(SECURITY_RULE, Some("command_execution"));
        assert_eq!(object["id"], "omen.security.command_execution");
        assert_eq!(object["properties"]["cwe"], "CWE-78");
        assert!(rule("omen.clone", None).get("properties").is_none());
    }

    #[test]
    fn a_critical_defect_has_its_line_and_its_reason() {
        let report = json!({"average_grade": "F", "files": [
            {"file": "a.rs", "critical_defects": [
                {"line": 3, "kind": "unwrap", "text": "x.unwrap();"}]},
            {"file": "b.rs"},
        ]});
        assert_eq!(
            results(&report),
            [row(
                "a.rs",
                Some(3),
                "warning",
                "Critical defect (unwrap), thus the TDG score of the file is 0: x.unwrap();"
            )]
        );
    }

    #[test]
    fn a_sink_that_is_a_critical_defect_has_one_result_in_all() {
        let sink = |line: u64| {
            json!({"file": "a.py", "category": "code_evaluation",
                   "callee_text": "eval", "range": {"start_line": line}})
        };
        let defect =
            |line: u64| json!({"line": line, "kind": "code_evaluation", "text": "eval(x)"});
        let report = json!({"analyzers": [
            {"analyzer": "security", "result": {"sinks": [sink(1), sink(1), sink(2)]}},
            {"analyzer": "tdg", "result": {"average_grade": "F", "files": [
                {"file": "a.py", "critical_defects": [defect(1), defect(1), defect(3)]}]}},
        ]});
        let lines: Vec<Option<u64>> = results(&report).iter().map(|result| result.1).collect();
        assert_eq!(lines, [Some(1), Some(1), Some(2), Some(3)]);
        assert_eq!(rule_ids(&report), ["omen.security.code_evaluation"; 4]);
    }

    #[test]
    fn a_path_becomes_a_uri_reference() {
        assert_eq!(uri_of("src/lib.rs"), "src/lib.rs");
        assert_eq!(uri_of("my dir/b c%.py"), "my%20dir/b%20c%25.py");
        assert_eq!(uri_of("a:b/\u{e9}#?.py"), "a%3Ab/%C3%A9%23%3F.py");
    }
}
