//! The command `omen security`: the sections, the filters, the formats, and the gate.

#[path = "support/fixture.rs"]
mod fixture;

use std::path::Path;

use serde_json::{json, Value};
use tempfile::TempDir;

const BASE: &str = "from flask import Flask\n\napp = Flask(__name__)\n\n@app.route(\"/run\", methods=[\"POST\"])\ndef run_command():\n    return helper()\n\ndef helper():\n    return 1\n";
const HEAD: &str = "import os\nfrom flask import Flask\n\napp = Flask(__name__)\n\n@app.route(\"/run\", methods=[\"POST\"])\ndef run_command():\n    return helper()\n\ndef helper():\n    os.system(\"x\" + os.environ[\"A\"])\n\ndef dead(expression):\n    eval(expression)\n";

fn omen(directory: &Path, arguments: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(directory)
        .args(arguments)
        .current_dir(directory)
        .output()
        .expect("omen starts")
}

fn json(directory: &Path, arguments: &[&str]) -> Value {
    let mut all = vec!["-f", "json"];
    all.extend_from_slice(arguments);
    let output = omen(directory, &all);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON")
}

fn project(source: &str) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    std::fs::write(directory.path().join("app.py"), source).expect("write");
    directory
}

fn two_commits() -> TempDir {
    two_commits_of(BASE, HEAD)
}

fn two_commits_of(base: &str, head: &str) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    let first = "2024-02-01T12:00:00Z";
    fixture::git(path, "ada", first, &["init", "--initial-branch", "main"]);
    std::fs::write(path.join("app.py"), base).expect("write");
    fixture::commit(path, "ada", first, "feat: add the app");
    let second = "2024-02-08T12:00:00Z";
    fixture::git(path, "grace", second, &["checkout", "-b", "feature"]);
    std::fs::write(path.join("app.py"), head).expect("write");
    fixture::commit(path, "grace", second, "feat: add a command");
    directory
}

#[test]
fn test_the_report_has_the_sinks_the_surface_and_the_paths() {
    let directory = project(HEAD);
    let report = json(directory.path(), &["security"]);
    assert_eq!(report["summary"]["sinks"], 2);
    assert_eq!(report["summary"]["entry_points"], 1);
    assert_eq!(report["summary"]["paths"], 1);
    assert_eq!(report["summary"]["sinks_with_no_known_entry"], 1);
    assert!(report["coverage"]["statement"]
        .as_str()
        .unwrap()
        .contains("does not mean that the code is safe"));
}

#[test]
fn test_each_section_gives_only_its_fields() {
    let directory = project(HEAD);
    let sinks = json(directory.path(), &["security", "sinks"]);
    assert!(sinks.get("sinks").is_some() && sinks.get("paths").is_none());
    let surface = json(directory.path(), &["security", "surface"]);
    assert!(surface.get("entry_points").is_some() && surface.get("sinks").is_none());
    let paths = json(directory.path(), &["security", "paths"]);
    assert!(paths.get("paths").is_some() && paths.get("entry_points").is_none());
}

#[test]
fn test_paths_can_be_filtered_by_sink_and_by_entry_point() {
    let directory = project(HEAD);
    let all = json(directory.path(), &["security", "paths"]);
    let entry = all["paths"][0]["entry"].as_str().unwrap().to_string();
    let sink = all["paths"][0]["sink"].as_str().unwrap().to_string();
    let by_entry = json(directory.path(), &["security", "paths", "--entry", &entry]);
    assert_eq!(by_entry["paths"].as_array().unwrap().len(), 1);
    let none = json(
        directory.path(),
        &["security", "paths", "--entry", "nobody"],
    );
    assert!(none["paths"].as_array().unwrap().is_empty());
    let by_sink = json(directory.path(), &["security", "paths", "--sink", &sink]);
    assert_eq!(by_sink["paths"].as_array().unwrap().len(), 1);
    let rejected = omen(directory.path(), &["security", "sinks", "--entry", &entry]);
    assert!(!rejected.status.success());
}

#[test]
fn test_mermaid_applies_to_paths_only() {
    let directory = project(HEAD);
    let output = omen(directory.path(), &["-f", "mermaid", "security", "paths"]);
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.starts_with("flowchart LR"), "{text}");
    assert!(text.contains("command_execution (CWE-78)"));
    let rejected = omen(directory.path(), &["-f", "mermaid", "security", "sinks"]);
    assert!(!rejected.status.success());
}

#[test]
fn test_sarif_has_one_result_for_each_sink() {
    let directory = project(HEAD);
    let output = omen(directory.path(), &["-f", "sarif", "security"]);
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).expect("SARIF");
    assert_eq!(value["version"], "2.1.0");
    assert_eq!(value["runs"][0]["results"].as_array().unwrap().len(), 2);
}

#[test]
fn test_a_suppression_with_a_reason_is_counted_and_removes_the_sink() {
    let source = HEAD.replace(
        "    os.system(",
        "    # omen:allow command_execution: reviewed\n    os.system(",
    );
    let directory = project(&source);
    let report = json(directory.path(), &["security"]);
    assert_eq!(report["summary"]["sinks"], 1);
    assert_eq!(report["summary"]["suppressed"], 1);
    assert_eq!(report["suppressed"][0]["reason"], "reviewed");
}

#[test]
fn test_the_gate_is_off_by_default_and_the_modes_follow_the_new_sinks() {
    let directory = two_commits();
    let path = directory.path();
    let off = omen(path, &["security", "-t", "main"]);
    assert!(off.status.success());
    let warn = omen(path, &["security", "-t", "main", "--gate", "warn"]);
    assert!(warn.status.success());
    assert!(String::from_utf8_lossy(&warn.stderr).contains("command_execution"));
    let error = omen(path, &["security", "-t", "main", "--gate", "error"]);
    assert_eq!(error.status.code(), Some(2));
    let other = omen(
        path,
        &[
            "security",
            "-t",
            "main",
            "--gate",
            "error",
            "--gate-category",
            "weak_hash",
        ],
    );
    assert!(
        other.status.success(),
        "a category that the change does not add"
    );
    let strong = omen(
        path,
        &[
            "security",
            "-t",
            "main",
            "--gate",
            "error",
            "--gate-basis",
            "imported_symbol",
            "--gate-category",
            "code_evaluation",
        ],
    );
    assert!(strong.status.success(), "the builtin `eval` has no import");
}

#[test]
fn test_an_unknown_gate_category_or_basis_is_an_error_that_lists_the_valid_values() {
    let directory = two_commits();
    let path = directory.path();
    let category = omen(
        path,
        &[
            "security",
            "-t",
            "main",
            "--gate",
            "error",
            "--gate-category",
            "command_execuion",
        ],
    );
    assert_eq!(category.status.code(), Some(1));
    let message = String::from_utf8_lossy(&category.stderr);
    assert!(message.contains("command_execuion"), "{message}");
    assert!(message.contains("command_execution"), "{message}");
    let basis = omen(
        path,
        &[
            "security",
            "-t",
            "main",
            "--gate",
            "error",
            "--gate-basis",
            "strong",
        ],
    );
    assert_eq!(basis.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&basis.stderr).contains("imported_symbol"));
    std::fs::write(
        path.join("omen.toml"),
        "[security]\ngate_categories = [\"command_execuion\"]\n",
    )
    .expect("write");
    let configured = omen(path, &["security"]);
    assert!(!configured.status.success());
    assert!(String::from_utf8_lossy(&configured.stderr).contains("command_execution"));
}

#[test]
fn test_the_gate_counts_an_experimental_finding_when_the_flag_is_set() {
    let directory = two_commits_of(
        "def run():\n    return 1\n",
        "def run():\n    return \"AKIAJ3KD92LQ7MZP5XWB\"\n",
    );
    let path = directory.path();
    let arguments = |experimental: bool| {
        let mut all = vec![
            "security",
            "-t",
            "main",
            "--gate",
            "error",
            "--gate-category",
            "hardcoded_credential",
        ];
        if experimental {
            all.push("--experimental");
        }
        all
    };
    assert!(omen(path, &arguments(false)).status.success());
    assert_eq!(omen(path, &arguments(true)).status.code(), Some(2));
}

#[test]
fn test_the_gate_uses_the_sinks_of_the_configuration() {
    let directory = two_commits_of(
        "def run(command):\n    return command\n",
        "import acme.shell as shell\n\ndef run(command):\n    shell.run_checked(command)\n",
    );
    let path = directory.path();
    std::fs::write(
        path.join("omen.toml"),
        "[security]\ngate = \"error\"\n\n[[security.sinks]]\ncategory = \"command_execution\"\nlanguages = [\"python\"]\nmodule = \"acme.shell\"\ncallee = \"run_checked\"\n",
    )
    .expect("write");
    let report = json(path, &["security", "sinks", "--gate", "off"]);
    assert_eq!(report["summary"]["sinks"], 1, "the normal command finds it");
    let gate = omen(path, &["security", "-t", "main"]);
    assert_eq!(gate.status.code(), Some(2), "the gate finds it too");
}

#[test]
fn test_a_renamed_file_does_not_fail_the_gate() {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    let first = "2024-02-01T12:00:00Z";
    fixture::git(path, "ada", first, &["init", "--initial-branch", "main"]);
    std::fs::write(
        path.join("old.py"),
        "import os\n\n\ndef run(command):\n    os.system(command)\n",
    )
    .expect("write");
    fixture::commit(path, "ada", first, "feat: add the command");
    let second = "2024-02-08T12:00:00Z";
    fixture::git(path, "grace", second, &["checkout", "-b", "feature"]);
    fixture::git(path, "grace", second, &["mv", "old.py", "new.py"]);
    fixture::commit(path, "grace", second, "refactor: rename the file");
    let gate = omen(path, &["security", "-t", "main", "--gate", "error"]);
    assert!(
        gate.status.success(),
        "{}",
        String::from_utf8_lossy(&gate.stderr)
    );
    let comment = omen(path, &["-f", "markdown", "diff", "-t", "main"]);
    assert!(!String::from_utf8_lossy(&comment.stdout).contains("| Sinks added | 1 |"));
}

#[test]
fn test_the_configuration_rejects_an_unknown_key_in_the_security_section() {
    let directory = project(HEAD);
    std::fs::write(
        directory.path().join("omen.toml"),
        "[security]\nunknown_key = 1\n",
    )
    .expect("write");
    let output = omen(directory.path(), &["security"]);
    assert!(!output.status.success());
}

#[test]
fn test_the_mcp_tool_gives_the_section_and_rejects_entry_outside_paths() {
    let directory = project(HEAD);
    let call = |arguments: Value| {
        let request = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "security", "arguments": arguments}
        });
        let responses = fixture::mcp_responses(directory.path(), &[request]);
        responses[0].to_string()
    };
    let sinks = call(json!({"section": "sinks"}));
    assert!(sinks.contains("command_execution"), "{sinks}");
    assert!(!sinks.contains("choke_points"), "{sinks}");
    let paths = call(json!({"section": "paths"}));
    assert!(paths.contains("choke_points"), "{paths}");
    let wrong = call(json!({"section": "sinks", "entry": "x"}));
    assert!(wrong.contains("invalid_argument"), "{wrong}");
}

#[test]
fn test_symbol_and_impact_have_the_security_field() {
    let directory = project(HEAD);
    let symbol = json(directory.path(), &["symbol", "helper"]);
    assert_eq!(
        symbol["security"]["sinks_in_body"][0]["category"],
        "command_execution"
    );
    assert_eq!(
        symbol["security"]["reachable_from"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let impact = json(directory.path(), &["impact", "run_command"]);
    assert_eq!(impact["security"]["entry_point"]["framework"], "flask");
    assert_eq!(impact["security"]["reaches"].as_array().unwrap().len(), 1);
}

#[test]
fn test_the_key_of_an_inline_handler_stays_in_the_security_analysis() {
    let route = "function setup() {\n  app.post('/run', (req, res) => { exec(req.body.c); });\n}\nsetup();\n";
    let header = "const express = require('express');\nconst { exec } = require('child_process');\nconst app = express();\n";
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    let first = "2024-02-01T12:00:00Z";
    fixture::git(path, "ada", first, &["init", "--initial-branch", "main"]);
    std::fs::write(path.join("server.js"), format!("{header}{route}")).expect("write");
    fixture::commit(path, "ada", first, "feat: add the server");
    let second = "2024-02-08T12:00:00Z";
    fixture::git(path, "grace", second, &["checkout", "-b", "feature"]);
    std::fs::write(path.join("server.js"), format!("{header}\n\n{route}")).expect("write");
    fixture::commit(path, "grace", second, "style: add blank lines");

    let security = json(path, &["security"]);
    assert!(security.to_string().contains("<inline@"), "{security}");
    for arguments in [
        &["deadcode"][..],
        &["symbol", "setup"],
        &["impact", "setup"],
        &["diff", "-t", "main"],
    ] {
        let output = json(path, arguments).to_string();
        assert!(!output.contains("<inline@"), "{arguments:?}: {output}");
    }
}

/// The gate of a directory counts the sinks of that directory.
#[test]
fn test_the_gate_applies_to_a_directory_of_the_repository() {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    let time = "2024-02-01T12:00:00Z";
    fixture::git(path, "ada", time, &["init", "--initial-branch", "main"]);
    for name in ["same", "changed"] {
        std::fs::create_dir(path.join(name)).expect("create");
        std::fs::write(path.join(name).join("app.py"), BASE).expect("write");
    }
    fixture::commit(path, "ada", time, "feat: add the apps");
    fixture::git(path, "ada", time, &["checkout", "-b", "feature"]);
    std::fs::write(path.join("changed/app.py"), HEAD).expect("write");
    std::fs::create_dir(path.join("new")).expect("create");
    std::fs::write(path.join("new/app.py"), HEAD).expect("write");
    fixture::commit(path, "ada", time, "feat: add a command");

    let gate = ["security", "-t", "main", "--gate", "error"];
    let of = |name: &str| omen(&path.join(name), &gate);
    let same = of("same");
    assert!(same.status.success(), "{same:?}");
    for name in ["changed", "new"] {
        let output = of(name);
        assert_eq!(output.status.code(), Some(2), "{name}");
        let verdict = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            verdict.contains("  app.py:11 [command_execution]"),
            "{verdict}"
        );
    }
}

/// A wildcard import must not hide a built-in sink from the gate.
#[test]
fn test_the_gate_counts_a_builtin_sink_in_a_file_with_a_wildcard_import() {
    let base = "from tkinter import *\n\ndef run(text):\n    return text\n";
    let head = "from tkinter import *\n\ndef run(text):\n    return eval(text)\n";
    let directory = two_commits_of(base, head);
    let output = omen(
        directory.path(),
        &["security", "-t", "main", "--gate", "error"],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("1 new sink"), "{stderr}");
}

/// The filters select the rows of the report. The gate compares the branch
/// with its base, thus no filter lets a new sink pass.
#[test]
fn test_a_filter_does_not_make_the_gate_weaker() {
    let directory = two_commits();
    let gate = ["security", "-t", "main", "--gate", "error"];
    for filter in [
        &[][..],
        &["--changed-since", "HEAD"],
        &["--glob", "nothing/**"],
        &["--glob", "*.go"],
        &["--exclude", "app.py"],
        &["--exclude-tests"],
    ] {
        let output = omen(directory.path(), &[&gate[..], filter].concat());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{filter:?}: {stderr}");
        assert!(stderr.contains("app.py:11 [command_execution]"), "{stderr}");
    }
}

/// The scope of the gate is the change of the branch: a branch that changes
/// only a file that omen cannot read was not measured.
#[test]
fn test_the_gate_tells_when_it_read_no_file_of_the_branch() {
    let directory = two_commits_of(BASE, BASE.replace("return 1", "return 2").as_str());
    let path = directory.path();
    let time = "2024-02-15T12:00:00Z";
    let gate = |target: &str| {
        let output = omen(path, &["security", "-t", target, "--gate", "error"]);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), stderr)
    };
    let (code, stderr) = gate("main");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stderr.contains("adds no sink"), "{stderr}");
    std::fs::write(path.join("notes.md"), "one\n").expect("write");
    fixture::commit(path, "grace", time, "docs: add the notes");
    let (code, stderr) = gate("feature~1");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stderr.contains("no source file is in its scope"),
        "{stderr}"
    );
    std::fs::write(path.join("Main.kt"), "fun main() {}\n").expect("write");
    fixture::commit(path, "grace", time, "feat: add a Kotlin file");
    let (code, stderr) = gate("feature~1");
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("did not read the source files"), "{stderr}");
}
