//! The places of the findings: the rules of the SARIF reports, the critical
//! defects of `tdg`, and the hidden couplings of `temporal`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

#[path = "support/fixture.rs"]
mod fixture;

use fixture::{append, cli_json, commit, fixture_repository, git, mcp_responses};

const DATE: &str = "2024-02-01T12:00:00Z";

fn create(repository: &Path, file: &str, text: &str) {
    std::fs::write(repository.join(file), text).expect("write a file");
}

/// The fixture repository with a commit that adds a stub, a debt comment, a
/// sink, and critical defects.
fn repository() -> tempfile::TempDir {
    let directory = fixture_repository();
    let root = directory.path();
    create(root, "sinks.py", "import subprocess\n\n# FIXME: correct the parser\n\ndef run(name):\n    eval(name)\n    subprocess.run(name, shell=True)\n\n\ndef later():\n    raise NotImplementedError\n",
    );
    create(root, "defects.rs", "pub fn first(value: Option<u32>) -> u32 {\n    value.unwrap()\n}\n\npub fn second(value: Option<u32>) -> u32 {\n    value\n        .unwrap()\n}\n\npub fn third() {\n    panic!(\"no\");\n}\n",
    );
    commit(root, "ada", DATE, "feat: add the defects");
    directory
}

fn stdout(repository: &Path, format: &str, arguments: &[&str]) -> String {
    // `fixture::omen` always asks for JSON.
    let output = Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(repository)
        .args(["-f", format])
        .args(arguments)
        .output()
        .expect("omen starts");
    assert!(
        output.status.success(),
        "omen {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 output")
}

fn sarif(repository: &Path, arguments: &[&str]) -> Value {
    serde_json::from_str(&stdout(repository, "sarif", arguments)).expect("SARIF")
}

/// The results of a tool call. The call must not fail.
fn tool(repository: &Path, name: &str, arguments: Value) -> Value {
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    });
    let response = mcp_responses(repository, &[request]).remove(0);
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("{response}"));
    assert_ne!(response["result"]["isError"], true, "{text}");
    serde_json::from_str(text).expect("JSON result")
}

/// The rule ids of the results of a SARIF document, after a check of the
/// structure that SARIF 2.1.0 requires.
fn checked_rule_ids(name: &str, sarif: &Value) -> BTreeSet<String> {
    let text = |value: &Value| -> String {
        let text = value.as_str().unwrap_or_else(|| panic!("{name}: {value}"));
        assert!(!text.is_empty(), "{name}");
        text.to_string()
    };
    assert_eq!(sarif["version"], "2.1.0", "{name}");
    assert!(text(&sarif["$schema"]).contains("sarif"), "{name}");
    let runs = sarif["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{name}");
    let driver = &runs[0]["tool"]["driver"];
    assert_eq!(driver["name"], "omen", "{name}");
    assert_eq!(driver["version"], env!("CARGO_PKG_VERSION"), "{name}");
    let rules = driver["rules"].as_array().expect("rules");
    let known: BTreeSet<String> = rules.iter().map(|rule| text(&rule["id"])).collect();
    assert_eq!(known.len(), rules.len(), "{name}: a rule occurs two times");
    for rule in rules {
        text(&rule["shortDescription"]["text"]);
    }
    let mut used = BTreeSet::new();
    for result in runs[0]["results"].as_array().expect("results") {
        used.insert(text(&result["ruleId"]));
        text(&result["message"]["text"]);
        assert!(
            ["none", "note", "warning", "error"].contains(&text(&result["level"]).as_str()),
            "{name}: {result}"
        );
        assert!(result.get("partialFingerprints").is_none(), "{name}");
        for location in result["locations"].as_array().expect("locations") {
            let place = &location["physicalLocation"];
            text(&place["artifactLocation"]["uri"]);
            if let Some(region) = place.get("region") {
                assert!(region["startLine"].as_u64().unwrap() >= 1, "{name}");
            }
        }
    }
    assert_eq!(used, known, "{name}: the rules are those that occur");
    used
}

fn sarif_rule_ids(repository: &Path, arguments: &[&str]) -> BTreeSet<String> {
    checked_rule_ids(&arguments.join(" "), &sarif(repository, arguments))
}

#[test]
fn test_each_command_gives_its_sarif_rules() {
    let directory = repository();
    let root = directory.path();
    let cases: [(&[&str], &[&str]); 9] = [
        (&["satd"], &["omen.satd.defect", "omen.satd.requirement"]),
        (&["stubs"], &["omen.stub.not_implemented"]),
        (&["deadcode"], &["omen.deadcode.function"]),
        (
            &["complexity", "--max-cyclomatic", "1"],
            &["omen.complexity"],
        ),
        (&["clones"], &["omen.clone"]),
        (&["smells"], &["omen.smell.cyclic_dependency"]),
        (&["flags", "--provider", "unleash"], &["omen.flag"]),
        (
            &["security"],
            &[
                "omen.security.code_evaluation",
                "omen.security.command_execution",
            ],
        ),
        (
            &["tdg"],
            &[
                "omen.security.code_evaluation",
                "omen.security.command_execution",
                "omen.tdg.panic",
                "omen.tdg.unwrap",
            ],
        ),
    ];
    let mut each = BTreeSet::new();
    for (arguments, expected) in cases {
        let ids = sarif_rule_ids(root, arguments);
        for id in expected {
            assert!(ids.contains(*id), "{arguments:?} gives {ids:?}, not {id}");
        }
        each.extend(ids);
    }
    // `all` gives the same rule to the same finding. It does not have the
    // options that give a finding to `complexity` and `flags`.
    let all = sarif_rule_ids(root, &["all"]);
    for id in &each {
        let with_option = ["omen.complexity", "omen.flag"].contains(&id.as_str());
        assert!(with_option || all.contains(id), "{id} is not in {all:?}");
    }
    // A command without findings gives a document without rules.
    assert!(sarif_rule_ids(root, &["graph"]).is_empty());
}

#[test]
fn test_all_gives_one_result_for_a_sink_that_two_sections_find() {
    let directory = repository();
    let sarif = sarif(directory.path(), &["all"]);
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    let evaluations: Vec<&Value> = results
        .iter()
        .filter(|result| result["ruleId"] == "omen.security.code_evaluation")
        .collect();
    assert_eq!(evaluations.len(), 1, "{evaluations:?}");
}

#[test]
fn test_diff_gives_its_new_findings_as_sarif() {
    let directory = repository();
    let sarif = sarif(directory.path(), &["diff", "--target", "main"]);
    let ids = checked_rule_ids("diff", &sarif);
    let expected = [
        "omen.satd.defect",
        "omen.security.code_evaluation",
        "omen.security.command_execution",
        "omen.stub.not_implemented",
    ];
    assert_eq!(ids.iter().map(String::as_str).collect::<Vec<_>>(), expected);
    let stub = sarif["runs"][0]["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|result| result["ruleId"] == "omen.stub.not_implemented")
        .unwrap();
    let place = &stub["locations"][0]["physicalLocation"];
    assert_eq!(place["artifactLocation"]["uri"], "sinks.py");
    assert_eq!(place["region"]["startLine"], 11);
}

/// The row of `defects.rs` in a report of `tdg`.
fn defects_row(report: &Value) -> &Value {
    report["files"]
        .as_array()
        .expect("files")
        .iter()
        .find(|row| row["file"] == "defects.rs")
        .expect("the row of defects.rs")
}

#[test]
fn test_tdg_gives_each_critical_defect_and_the_reason_of_the_zero() {
    let directory = repository();
    let root = directory.path();
    let report = cli_json(root, &["tdg"]);
    let row = defects_row(&report);
    assert_eq!(row["total"], 0.0);
    assert_eq!(row["critical_defects_count"], 3);
    assert_eq!(
        row["critical_defects"],
        json!([
            {"line": 2, "kind": "unwrap", "text": "value.unwrap()"},
            {"line": 7, "kind": "unwrap", "text": ".unwrap()"},
            {"line": 11, "kind": "panic", "text": "panic!(\"no\");"},
        ])
    );
    let reason = "The score is 0 because the file has 3 critical defects (1 panic, 2 unwrap)";
    for format in ["markdown", "text"] {
        let text = stdout(root, format, &["tdg"]);
        assert!(text.contains(reason), "{format}: {text}");
        assert!(text.contains(".unwrap()"), "{format}: {text}");
    }
}

#[test]
fn test_the_tdg_tool_limits_the_defects_of_each_file() {
    let directory = repository();
    let root = directory.path();
    let limited = tool(root, "tdg", json!({"max_defects": 1}));
    let row = defects_row(&limited["result"]);
    assert_eq!(row["critical_defects"].as_array().unwrap().len(), 1);
    assert_eq!(row["critical_defects_omitted"], 2);
    assert_eq!(row["critical_defects_count"], 3);
    let truncated = limited["truncated"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["path"] == "/files/*/critical_defects")
        .expect("the truncated list");
    // The two sinks of `sinks.py` are defects too.
    assert_eq!(truncated["total"], 5);
    assert_eq!(truncated["returned"], 2);

    let complete = tool(root, "tdg", json!({"max_defects": 0}));
    let row = defects_row(&complete["result"]);
    assert_eq!(row["critical_defects"].as_array().unwrap().len(), 3);
    assert!(row.get("critical_defects_omitted").is_none());
    assert_eq!(complete["truncated"], json!([]));
}

#[test]
fn test_temporal_lists_only_the_hidden_couplings_on_request() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, "ada", DATE, &["init", "--initial-branch", "main"]);
    create(root, "a.py", "from b import b\n\nb()\n");
    create(root, "b.py", "def b():\n    pass\n");
    create(root, "c.py", "def c():\n    pass\n");
    for round in 0..3 {
        for file in ["a.py", "b.py", "c.py"] {
            append(root, file, &format!("# {round}\n"));
        }
        commit(root, "ada", DATE, "feat: change");
    }
    let all = cli_json(root, &["temporal", "--since", "all"]);
    let values: Vec<&Value> = all["couplings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["dependency"])
        .collect();
    assert_eq!(values, ["import", "none", "none"]);
    assert_eq!(all["summary"]["hidden_couplings"], 2);
    assert_eq!(all["summary"]["unknown_dependencies"], 0);

    let hidden = cli_json(root, &["temporal", "--since", "all", "--hidden-only"]);
    assert_eq!(hidden["couplings"].as_array().unwrap().len(), 2);
    assert_eq!(hidden["summary"], all["summary"]);
    let result = tool(
        root,
        "temporal",
        json!({"since": "all", "hidden_only": true}),
    );
    assert_eq!(result["result"]["couplings"], hidden["couplings"]);
    assert_eq!(result["result"]["summary"], hidden["summary"]);
    assert_eq!(result["total_items"], 2);
}
