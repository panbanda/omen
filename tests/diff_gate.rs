//! The gate of `omen diff`: it counts only the problems that a change adds.

#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/programs.rs"]
mod programs;

use std::path::Path;
use std::process::Output;

use fixture::{commit, git, mcp_call, omen, omen_as};
use programs::{Program, PROGRAMS};
use serde_json::{json, Value};
use tempfile::TempDir;

const DATE: &str = "2024-01-01T12:00:00Z";

fn write(repository: &Path, file: &str, text: &str) {
    let path = repository.join(file);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    std::fs::write(path, text).expect("write file");
}

/// A repository with a commit on `main` and a commit on the branch `feature`.
fn branch(base: &[(&str, &str)], change: impl FnOnce(&Path)) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    git(path, "ada", DATE, &["init", "--initial-branch", "main"]);
    for (file, text) in base {
        write(path, file, text);
    }
    commit(path, "ada", DATE, "feat: base");
    git(path, "ada", DATE, &["checkout", "-b", "feature"]);
    change(path);
    git(path, "ada", DATE, &["add", "-A"]);
    git(path, "ada", DATE, &["commit", "-m", "feat: change"]);
    directory
}

fn diff(repository: &Path, arguments: &[&str]) -> Output {
    omen(repository)
        .args(["diff", "-t", "main"])
        .args(arguments)
        .output()
        .expect("omen starts")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn findings(report: &Value, kind: &str) -> Vec<(String, String)> {
    report["new_findings"]
        .as_array()
        .expect("new_findings")
        .iter()
        .filter(|finding| finding["kind"] == kind)
        .map(|finding| {
            let text = |key: &str| finding[key].as_str().expect("text").to_string();
            (text("file"), text("detail"))
        })
        .collect()
}

/// The functions that the gate must count and must not count, for one language.
fn functions_of(program: &Program) -> TempDir {
    let base = program.base_files();
    let base: Vec<(&str, &str)> = base.iter().map(|(f, t)| (f.as_str(), t.as_str())).collect();
    branch(&base, |path| program.change_files(path))
}

#[test]
fn the_gate_counts_only_a_new_function_and_a_function_that_grew_in_each_language() {
    for program in PROGRAMS {
        let directory = functions_of(program);
        let path = directory.path();
        let output = diff(path, &["--gate", "error"]);
        let verdict = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{}: {verdict}", program.name);
        let report: Value = serde_json::from_slice(&output.stdout).expect("the report is JSON");
        let main = program.path("main");
        let names: Vec<(String, String)> = findings(&report, "complexity")
            .into_iter()
            .map(|(file, detail)| (file, detail.split(':').next().unwrap().to_string()))
            .collect();
        assert_eq!(
            names,
            [
                (main.clone(), "grows".to_string()),
                (main.clone(), "fresh".to_string())
            ],
            "{}",
            program.name
        );
        assert_eq!(report["summary"]["new_complexity"], 2, "{}", program.name);
        assert!(
            verdict.contains("adds 2 problem(s)")
                && verdict.contains("[complexity] grows: cyclomatic 23 -> 24 (limit 20)")
                && verdict.contains("[complexity] fresh: cyclomatic 22 (limit 20)"),
            "{}: {verdict}",
            program.name
        );
        fn name(key: &Value) -> Option<&str> {
            key.as_str()?.rsplit(['#', '.']).next()
        }
        let moved: Vec<(&str, &str)> = report["symbols"]
            .as_array()
            .expect("symbols")
            .iter()
            .filter_map(|symbol| Some((name(&symbol["moved_from"])?, name(&symbol["key"])?)))
            .collect();
        assert!(
            moved.contains(&("travels", "travels")) && moved.contains(&("early", "late")),
            "{}: {moved:?}",
            program.name
        );

        let response = mcp_call(path, "diff", json!({"base": "main"}));
        assert_eq!(
            response["result"]["new_findings"], report["new_findings"],
            "{}",
            program.name
        );
    }
}

/// The functions that have no symbol: a callback, and an accessor of C#.
#[test]
fn a_function_without_a_symbol_is_counted_when_it_is_new_or_when_it_grew() {
    let branches = |count: usize| -> String {
        (0..count)
            .map(|n| format!("    if (n > {n}) {{ n += {n}; }}\n"))
            .collect()
    };
    let callback = |route: &str, count| {
        format!(
            "app.get('{route}', (n) => {{\n{}    return n;\n}});\n",
            branches(count)
        )
    };
    let accessor = |name: &str, count| {
        format!(
            "  public int {name} {{ get {{\n{}    return n;\n  }} }}\n",
            branches(count)
        )
    };
    let base = [
        (
            "a.js",
            format!("{}{}", callback("/a", 25), callback("/b", 22)),
        ),
        (
            "A.cs",
            format!(
                "class A {{\n  int n;\n{}{}}}\n",
                accessor("Same", 25),
                accessor("Grows", 22)
            ),
        ),
    ];
    let base: Vec<(&str, &str)> = base.iter().map(|(f, t)| (*f, t.as_str())).collect();
    let directory = branch(&base, |path| {
        let new = format!(
            "// The lines move.\n{}{}{}",
            callback("/a", 25),
            callback("/b", 23),
            "app.use((n) => {\n  switch (n) {\n".to_string()
                + &(0..25)
                    .map(|n| format!("    case {n}: return 'x{n}';\n"))
                    .collect::<String>()
                + "  }\n});\n"
        );
        write(path, "a.js", &new);
        let new = format!(
            "class A {{\n  int n;\n  int more;\n{}{}{}}}\n",
            accessor("Same", 25),
            accessor("Grows", 23),
            accessor("Fresh", 21)
        );
        write(path, "A.cs", &new);
    });
    let output = diff(directory.path(), &["--gate", "error"]);
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let details: Vec<String> = findings(&report, "complexity")
        .into_iter()
        .map(|(file, detail)| {
            let (_, measures) = detail.split_once(": ").expect("measures");
            format!("{file} {}", measures.split(',').next().unwrap())
        })
        .collect();
    assert_eq!(
        details,
        [
            "A.cs cyclomatic 23 -> 24 (limit 20)",
            "A.cs cyclomatic 22 (limit 20)",
            "a.js cyclomatic 23 -> 24 (limit 20)",
            "a.js cyclomatic 26 (limit 20)"
        ],
        "{report:#}"
    );
}

const PROBLEMS: &str = "import os\n\n\n# TODO: remove the shortcut\ndef later():\n    raise NotImplementedError\n\n\ndef remove(name):\n    os.system(\"rm \" + name)\n";

/// A change that adds a debt comment, a stub, and a sink.
fn problems() -> TempDir {
    branch(&[("a.py", "def one():\n    return 1\n")], |path| {
        write(path, "b.py", PROBLEMS);
    })
}

#[test]
fn the_gate_counts_a_new_stub_a_new_debt_comment_and_a_new_sink() {
    let directory = problems();
    let output = diff(directory.path(), &["--gate", "error"]);
    let verdict = stderr(&output);
    assert_eq!(output.status.code(), Some(2), "{verdict}");
    for text in [
        "adds 3 problem(s)",
        "b.py:4 [debt comment]",
        "[stub] ",
        "[command_execution] os.system",
    ] {
        assert!(verdict.contains(text), "{text}: {verdict}");
    }
    assert!(serde_json::from_slice::<Value>(&output.stdout).is_ok());
}

#[test]
fn a_kind_selects_what_the_gate_counts() {
    let directory = problems();
    let path = directory.path();
    let count = |arguments: &[&str]| {
        let output = diff(path, arguments);
        let verdict = stderr(&output);
        let line = verdict
            .lines()
            .find(|line| line.starts_with("The change adds"));
        (output.status.code(), line.unwrap_or(&verdict).to_string())
    };
    let one = "The change adds 1 problem(s) that the gate counts:".to_string();
    let none = "The change adds no problem that the gate counts.".to_string();
    for kind in ["stubs", "satd", "security"] {
        let found = count(&["--gate", "error", "--gate-kind", kind]);
        assert_eq!(found, (Some(2), one.clone()), "{kind}");
    }
    let found = count(&["--gate", "error", "--gate-kind", "complexity"]);
    assert_eq!(found, (Some(0), none.clone()));

    write(
        path,
        "omen.toml",
        "[diff]\ngate = \"error\"\ngate_kinds = [\"complexity\"]\n",
    );
    assert_eq!(count(&[]), (Some(0), none));
    let found = count(&["--gate-kind", "stubs", "--gate-kind", "satd"]);
    assert_eq!(found.0, Some(2));
    assert!(found.1.contains("adds 2 problem(s)"), "{found:?}");
    assert_eq!(
        diff(path, &["--gate", "off", "--gate-kind", "satd"])
            .status
            .code(),
        Some(0)
    );

    write(path, "omen.toml", "[diff]\ngate_kinds = [\"clones\"]\n");
    let output = diff(path, &[]);
    assert_ne!(output.status.code(), Some(0));
    assert!(stderr(&output).contains("clones"), "{}", stderr(&output));
}

#[test]
fn the_report_is_complete_in_each_format_and_the_mode_decides_the_status() {
    let directory = problems();
    let path = directory.path();
    for format in ["text", "json", "markdown"] {
        let run = |mode: Option<&str>| {
            let mut command = omen_as(path, format);
            command.args(["diff", "-t", "main"]);
            command.args(mode.map(|mode| ["--gate", mode]).into_iter().flatten());
            command.output().expect("omen starts")
        };
        // The time of the run is not a part of the report.
        let report = |output: &Output| -> String {
            let text = String::from_utf8(output.stdout.clone()).expect("UTF-8");
            let lines = text.lines();
            lines
                .filter(|line| !line.to_lowercase().contains("generated"))
                .collect()
        };
        let plain = run(None);
        assert_eq!(plain.status.code(), Some(0), "{format}");
        assert!(!stderr(&plain).contains("The change adds"), "{format}");
        for (mode, status) in [("off", 0), ("warn", 0), ("error", 2)] {
            let output = run(Some(mode));
            assert_eq!(output.status.code(), Some(status), "{format} {mode}");
            assert_eq!(report(&output), report(&plain), "{format} {mode}");
            assert_eq!(
                stderr(&output).contains("adds 3 problem(s)"),
                mode != "off",
                "{format} {mode}"
            );
        }
    }
}

#[test]
fn a_problem_in_a_function_that_moved_is_not_new() {
    let head = "import os\n\n\n# TODO: move this\ndef other():\n    return 1\n";
    let tail = "\n\n# TODO: remove the shortcut\ndef later():\n    # FIXME: slow\n    raise NotImplementedError\n\n\ndef remove(name):\n    os.system(\"rm \" + name)\n";
    let directory = branch(
        &[("a.py", &format!("{head}{tail}")), ("b.py", "import os\n")],
        |path| {
            write(path, "a.py", head);
            write(
                path,
                "b.py",
                &format!("import os\n{}", tail.replace("remove(", "erase(")),
            );
        },
    );
    let output = diff(directory.path(), &["--gate", "error"]);
    let verdict = stderr(&output);
    assert_eq!(output.status.code(), Some(0), "{verdict}");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(report["new_findings"], json!([]));
    // The report still has the facts of the security analysis.
    assert_eq!(
        report["security"]["sinks_added"].as_array().map(Vec::len),
        Some(1)
    );
}

#[test]
fn a_gate_that_read_no_changed_source_file_says_that_it_measured_nothing() {
    let gate = |file: &str, text: &str| {
        let directory = branch(&[("a.py", "def one():\n    return 1\n")], |path| {
            write(path, file, text);
        });
        let output = diff(directory.path(), &["--gate", "error"]);
        (output.status.code(), stderr(&output))
    };
    let (status, verdict) = gate("App.kt", "fun main() {}\n");
    assert_eq!(status, Some(2), "{verdict}");
    assert!(verdict.contains("The gate measured nothing"), "{verdict}");
    let (status, verdict) = gate("NOTES.md", "Text\n");
    assert_eq!(status, Some(0), "{verdict}");
    assert!(verdict.contains("The gate measured nothing"), "{verdict}");
}

#[test]
fn a_changed_file_over_the_size_limit_is_named() {
    let line = "    value = 1\n";
    let large = format!("def one():\n{}", line.repeat(1_000_100 / line.len()));
    let directory = branch(&[("a.py", "def one():\n    return 1\n")], |path| {
        write(path, "a.py", &large);
    });
    let output = diff(directory.path(), &["--gate", "error"]);
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(
        report["not_analyzed"]["over_size_limit"]["files"],
        json!(["a.py"])
    );
}
