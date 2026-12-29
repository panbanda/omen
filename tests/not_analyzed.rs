//! The block `not_analyzed`: the source files that a report says nothing
//! about, or not all, in each command and in each tool.

#[path = "support/fixture.rs"]
mod fixture;

use std::path::Path;
use std::process::Output;

use fixture::{commit, git, mcp_responses, omen};
use serde_json::{json, Value};
use tempfile::TempDir;

const DATE: &str = "2024-01-01T12:00:00Z";

fn write(root: &Path, file: &str, text: &str) {
    std::fs::write(root.join(file), text).expect("write");
}

/// A repository with one commit of these files.
fn repository(files: &[(&str, &str)]) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let root = directory.path();
    git(root, "ada", DATE, &["init", "--initial-branch", "main"]);
    for (file, text) in files {
        write(root, file, text);
    }
    commit(root, "ada", DATE, "feat: start");
    directory
}

fn run(root: &Path, arguments: &[&str]) -> Output {
    omen(root).args(arguments).output().expect("omen starts")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("JSON")
}

/// The block of a report: in its summary, or in the report without a summary.
fn block(report: &Value) -> &Value {
    match report.get("summary") {
        Some(summary) if summary.is_object() => &summary["not_analyzed"],
        _ => &report["not_analyzed"],
    }
}

/// The commands that read source files, and the commands of these that have
/// the tree of each file.
const COMMANDS: &[(&[&str], bool)] = &[
    (&["complexity"], true),
    (&["satd"], true),
    (&["stubs"], true),
    (&["deadcode"], true),
    (&["clones"], true),
    (&["cohesion"], true),
    (&["graph"], true),
    (&["repomap"], true),
    (&["smells"], true),
    (&["security"], true),
    (&["hotspot"], true),
    (&["tdg"], true),
    (&["defect"], true),
    // `flags` parses only a file that has the name of a provider.
    (&["flags"], false),
    (&["score"], true),
    (&["context"], true),
    (&["outline"], true),
    (&["all"], true),
    (&["symbol", "whole"], true),
    (&["impact", "whole"], true),
    (&["churn"], false),
    (&["temporal"], false),
    (&["ownership"], false),
    (&["changes"], false),
];

#[test]
fn each_command_and_each_tool_names_the_files_that_it_did_not_analyze() {
    let files = [
        ("whole.py", "def whole():\n    return 1\n"),
        ("broken.py", "def broken(:\n    return = 2\n"),
        ("Main.kt", "fun main() { TODO() }\n"),
        ("Other.kts", "println(1)\n"),
        ("App.swift", "print(1)\n"),
        ("notes.md", "one\n"),
    ];
    let directory = repository(&files);
    let root = directory.path();
    let languages = json!([
        {"language": "Kotlin", "files": 2},
        {"language": "Swift", "files": 1}
    ]);
    let errors = json!({"total": 1, "files": ["broken.py"]});
    let mut problems = Vec::new();
    let mut check = |name: &str, block: &Value, has_tree: bool| {
        if block["unsupported_languages"] != languages {
            problems.push(format!("{name}: {block}"));
        }
        if has_tree && block["syntax_errors"] != errors {
            problems.push(format!("{name}: {block}"));
        }
    };
    let mut requests = Vec::new();
    for (command, has_tree) in COMMANDS {
        let output = run(root, command);
        assert!(output.status.success(), "{command:?}: {}", stderr(&output));
        check(&format!("{command:?}"), block(&report(&output)), *has_tree);
        let note =
            "3 source files of a language that this analysis does not support (Kotlin 2, Swift 1)";
        assert_eq!(stderr(&output).matches(note).count(), 1, "{command:?}");

        if *command == ["all"] {
            for section in report(&output)["analyzers"].as_array().expect("sections") {
                let name = section["analyzer"].as_str().expect("a name");
                let has_tree = COMMANDS.iter().any(|(one, tree)| *one == [name] && *tree);
                check(
                    &format!("section {name}"),
                    block(&section["result"]),
                    has_tree,
                );
            }
        }

        let (tool, arguments) = match command {
            ["all"] => continue,
            ["symbol", name] => ("get_symbol", json!({"name": name})),
            ["impact", name] => ("impact", json!({"symbol": name})),
            [name, ..] => (*name, json!({})),
            [] => unreachable!("each command has a name"),
        };
        requests.push((tool, arguments, *has_tree));
    }
    requests.push(("task_context", json!({"name": "whole"}), true));
    let calls: Vec<Value> = requests
        .iter()
        .enumerate()
        .map(|(id, (tool, arguments, _))| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                   "params": {"name": tool, "arguments": arguments}})
        })
        .collect();
    for ((tool, _, has_tree), response) in requests.iter().zip(mcp_responses(root, &calls)) {
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        let envelope: Value = serde_json::from_str(text).expect("JSON");
        check(&format!("MCP {tool}"), &envelope["not_analyzed"], *has_tree);
        assert!(block(&envelope["result"]).is_null(), "MCP {tool}");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The syntax error of each language, for an analyzer that parses the file and
/// for an analyzer that reads the index.
#[test]
fn a_syntax_error_of_each_language_is_in_the_block() {
    const BROKEN: &[(&str, &str)] = &[
        ("a.go", "package a\nfunc ( {\n"),
        ("a.rs", "fn ( {\n"),
        ("a.py", "def (:\n"),
        ("a.ts", "function ( {\n"),
        ("a.js", "function ( {\n"),
        ("a.tsx", "function ( {\n"),
        ("a.jsx", "function ( {\n"),
        ("A.java", "class { void ( }\n"),
        ("a.c", "int ( {\n"),
        ("a.cpp", "class { int ( {\n"),
        ("A.cs", "class { void ( }\n"),
        ("a.rb", "def (\nclass\n"),
        ("a.php", "<?php function ( {\n"),
        ("a.sh", "if then (\n"),
    ];
    let directory = repository(BROKEN);
    let root = directory.path();
    let mut names: Vec<&str> = BROKEN.iter().map(|(file, _)| *file).collect();
    names.sort_unstable();
    for command in ["complexity", "satd", "stubs", "graph", "deadcode"] {
        let report = report(&run(root, &[command]));
        let errors = &block(&report)["syntax_errors"];
        assert_eq!(errors["total"], BROKEN.len(), "{command}: {errors}");
        assert_eq!(errors["files"], json!(names[..5]), "{command}");
        for (file, _) in BROKEN {
            let output = run(root, &[command, "--glob", file]);
            let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
            assert_eq!(
                block(&report)["syntax_errors"],
                json!({"total": 1, "files": [file]}),
                "{command} {file}"
            );
        }
    }
}

/// Without such files there is no block and no line. A file that the
/// configuration or a filter removes is not in the block.
#[test]
fn nothing_to_say_gives_no_block_and_no_line() {
    let directory = repository(&[
        ("whole.py", "def whole():\n    return 1\n"),
        ("notes.md", "one\n"),
        ("site.css", "a {}\n"),
        ("query.sql", "select 1;\n"),
    ]);
    let root = directory.path();
    for (command, _) in COMMANDS {
        let output = run(root, command);
        assert!(!stderr(&output).contains("Note:"), "{}", stderr(&output));
        assert!(block(&report(&output)).is_null(), "{command:?}");
    }
    write(root, "Main.kt", "fun main() {}\n");
    for arguments in [["satd", "--glob", "*.py"], ["satd", "--exclude", "*.kt"]] {
        assert!(block(&report(&run(root, &arguments))).is_null());
    }
    assert!(block(&report(&run(root, &["satd"]))).is_object());
    write(root, "omen.toml", "exclude = [\"*.kt\"]\n");
    assert!(block(&report(&run(root, &["satd"]))).is_null());
}

/// The files come from the commit of `--ref`, as the source files do.
#[test]
fn a_reference_gives_the_files_of_its_commit() {
    let directory = repository(&[("Main.kt", "fun main() {}\n"), ("a.py", "a = 1\n")]);
    let root = directory.path();
    git(root, "ada", DATE, &["rm", "-q", "Main.kt"]);
    commit(root, "ada", DATE, "fix: remove the file");
    assert!(block(&report(&run(root, &["satd"]))).is_null());
    let earlier = report(&run(root, &["satd", "--ref", "HEAD~1"]));
    assert_eq!(
        block(&earlier)["unsupported_languages"][0]["language"],
        "Kotlin"
    );
}

const GATES: &[&[&str]] = &[
    &["complexity", "--gate"],
    &["stubs", "--gate"],
    &["score", "--gate"],
    &["mutation", "--dry-run", "--gate"],
];

#[test]
fn a_gate_that_read_no_file_of_the_code_in_its_scope_fails() {
    let directory = repository(&[("Main.kt", "fun main() { TODO() }\n")]);
    let root = directory.path();
    let nothing = "The gate measured nothing";
    for gate in GATES {
        let failed = run(root, &[gate, &["error"][..]].concat());
        assert!(
            stderr(&failed).contains(nothing),
            "{gate:?}: {}",
            stderr(&failed)
        );
        assert_eq!(failed.status.code(), Some(2), "{gate:?}");
        assert!(!stderr(&failed).contains("within thresholds"));
        // Without a file there is no score, thus the command itself fails.
        if gate[0] == "score" {
            continue;
        }
        let warned = run(root, &[gate, &["warn"][..]].concat());
        assert!(stderr(&warned).contains(nothing), "{gate:?}");
        assert_eq!(warned.status.code(), Some(0), "{gate:?}");
    }
    let security = ["security", "--gate", "error", "--target", "HEAD"];
    let failed = run(root, &security);
    assert!(stderr(&failed).contains(nothing), "{}", stderr(&failed));
    assert_eq!(failed.status.code(), Some(2));
}

/// The scope of the gate is the change. A change of the documentation passes,
/// and a change of a file that omen cannot read fails.
#[test]
fn a_gate_on_a_change_measures_the_files_of_the_change() {
    let directory = repository(&[
        ("a.py", "def whole():\n    return 1\n"),
        ("Main.kt", "fun main() {}\n"),
        ("notes.md", "one\n"),
    ]);
    let root = directory.path();
    let gate = |command: &str| {
        run(
            root,
            &[command, "--changed-since", "HEAD", "--gate", "error"],
        )
    };
    for command in ["complexity", "stubs"] {
        write(root, "Main.kt", "fun main() {}\n");
        write(root, "notes.md", "two\n");
        let passed = gate(command);
        assert_eq!(passed.status.code(), Some(0), "{}", stderr(&passed));
        assert!(stderr(&passed).contains("no source file is in its scope"));
        write(root, "Main.kt", "fun main() { println(1) }\n");
        let failed = gate(command);
        assert_eq!(failed.status.code(), Some(2), "{}", stderr(&failed));
    }
}

/// The review of a branch names the changed files that omen did not read.
#[test]
fn a_diff_names_the_changed_files_that_omen_did_not_read() {
    let directory = repository(&[
        ("a.py", "def whole():\n    return 1\n"),
        ("Old.kt", "fun old() {}\n"),
    ]);
    let root = directory.path();
    git(root, "ada", DATE, &["checkout", "-qb", "feature"]);
    write(root, "New.kt", "fun new() {}\n");
    write(root, "a.py", "def whole(:\n    return = 1\n");
    commit(root, "ada", DATE, "feat: add a file");
    let expected = json!({
        "unsupported_languages": [{"language": "Kotlin", "files": 1}],
        "syntax_errors": {"total": 1, "files": ["a.py"]}
    });
    let output = run(root, &["diff", "--target", "main"]);
    assert_eq!(report(&output)["not_analyzed"], expected);
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                      "params": {"name": "diff", "arguments": {"base": "main"}}});
    let response = &mcp_responses(root, &[call])[0];
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    let envelope: Value = serde_json::from_str(text).expect("JSON");
    assert_eq!(envelope["not_analyzed"], expected);
    let comment = std::process::Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(root)
        .args(["-f", "markdown", "diff", "--target", "main"])
        .output()
        .expect("omen starts");
    assert!(String::from_utf8_lossy(&comment.stdout).contains("(Kotlin 1)"));
}

/// A Vue component is source code that only the index reads.
#[test]
fn a_component_is_in_the_block_of_an_analyzer_without_the_index() {
    let component = "<script>\nexport function run() { return 1; }\n</script>\n";
    let directory = repository(&[("App.vue", component)]);
    let root = directory.path();
    let complexity = report(&run(root, &["complexity"]));
    assert_eq!(
        block(&complexity)["unsupported_languages"],
        json!([{"language": "Vue", "files": 1}])
    );
    assert!(block(&report(&run(root, &["graph"]))).is_null());
    let gated = run(root, &["complexity", "--gate", "error"]);
    assert_eq!(gated.status.code(), Some(2));
}
