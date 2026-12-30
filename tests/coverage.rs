//! `diff --coverage` and `complexity --coverage`: the lines that no test ran,
//! from the report of a test run.

#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/programs.rs"]
mod programs;

use std::path::Path;
use std::time::{Duration, SystemTime};

use fixture::{cli_json, commit, git, mcp_call, omen, omen_as};
use programs::{Program, PROGRAMS};
use serde_json::{json, Value};
use tempfile::TempDir;

const DATE: &str = "2024-01-01T12:00:00Z";
const REPORT: &str = "lcov.info";

fn write(path: &Path, file: &str, text: &str) {
    std::fs::write(path.join(file), text).expect("write file");
}

/// A repository on the branch `feature`. The branch changes `tested` and adds
/// `fresh` in one file, adds a file, and removes a function of a third file.
fn repository(program: &Program) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    git(path, "ada", DATE, &["init", "--initial-branch", "main"]);
    std::fs::create_dir(path.join("src")).expect("directory");
    let f = |name: &str, branches: usize| program.function(name, branches);
    let main = [f("tested", 2), f("same", 3)];
    write(path, &program.path("main"), &program.file("Main", &main));
    let cut = [f("one", 1), f("two", 2)];
    write(path, &program.path("cut"), &program.file("Cut", &cut));
    commit(path, "ada", DATE, "feat: base");
    git(path, "ada", DATE, &["checkout", "-b", "feature"]);

    let main = [f("tested", 3), f("same", 3), f("fresh", 2)];
    write(path, &program.path("main"), &program.file("Main", &main));
    write(path, &program.path("cut"), &program.file("Cut", &cut[..1]));
    let extra = program.file("Extra", &[f("extra", 1)]);
    write(path, &program.path("extra"), &extra);
    commit(path, "ada", DATE, "feat: change");
    directory
}

/// The lines of the conditions and of their bodies in a file. The first line is 1.
fn branch_lines(path: &Path, file: &str) -> (Vec<u32>, Vec<u32>) {
    let text = std::fs::read_to_string(path.join(file)).expect("file");
    let lines = |of: fn(&str) -> bool| -> Vec<u32> {
        (1..)
            .zip(text.lines())
            .filter(|(_, line)| of(line.trim()))
            .map(|(number, _)| number)
            .collect()
    };
    (
        lines(|line| line.starts_with("if ")),
        lines(|line| line.contains("+= ") || line.contains("$((n + ")),
    )
}

/// An LCOV report for the main file: each condition ran, and no body.
fn write_report(path: &Path, file: &str) -> Vec<u32> {
    let (conditions, bodies) = branch_lines(path, file);
    let mut report = format!("TN:\nSF:{}\n", path.join(file).display());
    for (lines, count) in [(&conditions, 4), (&bodies, 0)] {
        for line in lines {
            report.push_str(&format!("DA:{line},{count}\n"));
        }
    }
    write(path, REPORT, &(report + "end_of_record\n"));
    bodies
}

fn symbol<'a>(report: &'a Value, name: &str) -> &'a Value {
    let symbols = report["symbols"].as_array().expect("symbols");
    let found = symbols.iter().find(|symbol| symbol["name"] == name);
    found.unwrap_or_else(|| panic!("no {name} in {symbols:?}"))
}

#[test]
fn the_changed_lines_that_no_test_ran_are_in_the_change_set_in_each_language() {
    for program in PROGRAMS {
        let name = program.name;
        let directory = repository(program);
        let path = directory.path();
        let main = program.path("main");
        // The bodies of `tested`, then of `same`, then of `fresh`.
        let bodies = write_report(path, &main);
        assert_eq!(bodies.len(), 8, "{name}");

        let report_path = path.join(REPORT);
        let report_path = report_path.to_str().expect("UTF-8");
        let cli = cli_json(path, &["diff", "-t", "main", "--coverage", report_path]);
        let mcp =
            mcp_call(path, "diff", json!({"base": "main", "coverage": REPORT}))["result"].take();
        for report in [&cli, &mcp] {
            let tested = symbol(report, "tested");
            assert_eq!(tested["executable_changed_lines"], 2, "{name}");
            assert_eq!(tested["uncovered_lines"], json!([bodies[2]]), "{name}");
            let fresh = symbol(report, "fresh");
            assert_eq!(fresh["executable_changed_lines"], 4, "{name}");
            assert_eq!(fresh["uncovered_lines"], json!(bodies[6..]), "{name}");
            for absent in ["extra", "two"] {
                let symbol = symbol(report, absent);
                assert_eq!(symbol.get("executable_changed_lines"), None, "{name}");
                assert_eq!(symbol.get("uncovered_lines"), None, "{name}");
            }
            assert_eq!(report["summary"]["executable_changed_lines"], 6, "{name}");
            assert_eq!(report["summary"]["uncovered_changed_lines"], 3, "{name}");
            // The change adds no line to the file `cut`, thus it is not in a list.
            assert_eq!(
                report["coverage"],
                json!({
                    "not_in_report": [{"file": program.path("extra"), "is_test": false}],
                    "out_of_date": [],
                    "newer_than_report": [],
                }),
                "{name}"
            );
        }
        let text = markdown(path, &["--coverage", report_path]);
        let cell = format!("| 1 of 2: {} |\n", bodies[2]);
        assert!(text.contains(&cell), "{name}: {text}");
        assert!(text.contains("| not in report |\n"), "{name}: {text}");
        assert!(
            text.contains("| Changed lines that no test ran | 3 of 6 |"),
            "{name}"
        );
    }
}

fn markdown(path: &Path, arguments: &[&str]) -> String {
    let output = omen_as(path, "markdown")
        .args(["diff", "-t", "main"])
        .args(arguments)
        .output()
        .expect("omen starts");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).expect("UTF-8")
}

#[test]
fn each_function_has_its_executable_and_its_covered_lines_in_each_language() {
    for program in PROGRAMS {
        let name = program.name;
        let directory = repository(program);
        let path = directory.path();
        write_report(path, &program.path("main"));
        let report_path = path.join(REPORT);
        let report_path = report_path.to_str().expect("UTF-8");
        let cli = cli_json(path, &["complexity", "--coverage", report_path]);
        let commit = cli_json(
            path,
            &["--ref", "HEAD", "complexity", "--coverage", report_path],
        );
        let mcp = mcp_call(path, "complexity", json!({"coverage": REPORT}))["result"].take();
        for report in [&cli, &commit, &mcp] {
            let mut functions: Vec<(String, Value, Value)> = Vec::new();
            for file in report["files"].as_array().expect("files") {
                for function in file["functions"].as_array().expect("functions") {
                    let value = |key: &str| function.get(key).cloned().unwrap_or(Value::Null);
                    let function_name = function["name"].as_str().expect("name").to_string();
                    functions.push((
                        function_name,
                        value("executable_lines"),
                        value("covered_lines"),
                    ));
                }
            }
            functions.sort_by(|left, right| left.0.cmp(&right.0));
            let expected = [
                ("extra", Value::Null, Value::Null),
                ("fresh", json!(4), json!(2)),
                ("one", Value::Null, Value::Null),
                ("same", json!(6), json!(3)),
                ("tested", json!(6), json!(3)),
            ]
            .map(|(name, executable, covered)| (name.to_string(), executable, covered));
            assert_eq!(functions, expected, "{name}");
            let files: Vec<&Value> = report["coverage"]["not_in_report"]
                .as_array()
                .expect("not_in_report")
                .iter()
                .map(|row| &row["file"])
                .collect();
            assert_eq!(
                files,
                [&program.path("cut"), &program.path("extra")],
                "{name}"
            );
        }
    }
}

fn set_time(path: &Path, seconds: u64) {
    let file = std::fs::File::options()
        .write(true)
        .open(path)
        .expect("file");
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
        .expect("time");
}

#[test]
fn an_old_report_is_not_silent() {
    let program = &PROGRAMS[0];
    let directory = repository(program);
    let path = directory.path();
    let main = program.path("main");
    write_report(path, &main);
    let report = path.join(REPORT);
    let arguments = [
        "diff",
        "-t",
        "main",
        "--coverage",
        report.to_str().expect("UTF-8"),
    ];
    let row = json!([{"file": main, "is_test": false}]);

    // The file changed after the report: a note, and the numbers stay.
    set_time(&report, 1000);
    set_time(&path.join(&main), 2000);
    let value = cli_json(path, &arguments);
    assert_eq!(value["coverage"]["newer_than_report"], row);
    assert_eq!(value["coverage"]["out_of_date"], json!([]));
    assert_eq!(symbol(&value, "tested")["executable_changed_lines"], 2);
    let notes = value["notes"].to_string();
    assert!(
        notes.contains("is older than 1 file(s) (src/main.go)"),
        "{notes}"
    );
    let output = omen(path)
        .args(["complexity", "--coverage", REPORT])
        .output()
        .expect("omen starts");
    let stderr = String::from_utf8(output.stderr).expect("UTF-8");
    assert!(
        stderr.contains("Note: The coverage report is older than"),
        "{stderr}"
    );

    // The working tree is not the content of HEAD.
    let text = std::fs::read_to_string(path.join(&main)).expect("file");
    write(path, &main, &format!("{text}// an edit\n"));
    let notes = cli_json(path, &arguments)["notes"].to_string();
    assert!(notes.contains("add --worktree"), "{notes}");
    git(path, "ada", DATE, &["checkout", &main]);

    // The report has a line after the end of the file: no number is correct.
    write(path, REPORT, &format!("SF:{main}\nDA:1,1\nDA:9999,1\n"));
    let value = cli_json(path, &arguments);
    assert_eq!(value["coverage"]["out_of_date"], row);
    assert_eq!(
        symbol(&value, "tested").get("executable_changed_lines"),
        None
    );
    assert_eq!(value["summary"].get("executable_changed_lines"), None);
}

#[test]
fn a_change_without_an_executable_line_has_no_total() {
    let program = &PROGRAMS[0];
    let directory = repository(program);
    let path = directory.path();
    write(
        path,
        REPORT,
        &format!("SF:{}\nDA:1,1\n", program.path("main")),
    );
    let report = path.join(REPORT);
    let report = report.to_str().expect("UTF-8");
    let value = cli_json(path, &["diff", "-t", "main", "--coverage", report]);
    assert_eq!(value["summary"].get("uncovered_changed_lines"), None);
    assert_eq!(symbol(&value, "tested")["executable_changed_lines"], 0);
    assert_eq!(symbol(&value, "tested")["uncovered_lines"], json!([]));
    let text = markdown(path, &["--coverage", report]);
    assert!(text.contains("| no executable line |"), "{text}");
}

#[test]
fn an_incorrect_report_is_an_error_before_the_result() {
    let directory = repository(&PROGRAMS[0]);
    let path = directory.path();
    write(path, "bad.json", "{}");
    write(path, "other.info", "SF:/ci/build/x.go\nDA:1,1\n");
    for (file, reason) in [
        ("bad.json", "Supported: lcov"),
        ("other.info", "/ci/build/x.go"),
        ("absent.info", "absent.info"),
    ] {
        for command in [&["diff", "-t", "main"][..], &["complexity"]] {
            let output = omen(path)
                .args(command)
                .args(["--coverage", file])
                .output()
                .expect("omen starts");
            assert_eq!(output.status.code(), Some(1), "{file}");
            assert!(output.stdout.is_empty(), "{file}");
            let stderr = String::from_utf8(output.stderr).expect("UTF-8");
            assert!(stderr.contains(reason), "{file}: {stderr}");
        }
        for name in ["diff", "complexity"] {
            let error = mcp_call(path, name, json!({"coverage": file}))["error"].take();
            assert_eq!(error["param"], "coverage", "{file}: {error}");
            let code = if file == "absent.info" {
                "not_found"
            } else {
                "invalid_argument"
            };
            assert_eq!(error["code"], code, "{file}: {error}");
        }
    }
    let outside = TempDir::new().expect("temporary directory");
    write(outside.path(), REPORT, "SF:src/main.go\nDA:1,1\n");
    let report = outside.path().join(REPORT);
    let error = mcp_call(path, "diff", json!({"coverage": report}))["error"].take();
    assert_eq!(error["code"], "path_outside_root", "{error}");
}

#[test]
fn a_format_without_the_coverage_says_so() {
    let program = &PROGRAMS[0];
    let directory = repository(program);
    let path = directory.path();
    write_report(path, &program.path("main"));
    for (format, command) in [
        ("text", &["diff", "-t", "main"][..]),
        ("sarif", &["complexity"]),
    ] {
        let output = omen_as(path, format)
            .args(command)
            .args(["--coverage", REPORT])
            .output()
            .expect("omen starts");
        assert!(output.status.success(), "{format}");
        let stderr = String::from_utf8(output.stderr).expect("UTF-8");
        assert!(stderr.contains("the coverage."), "{format}: {stderr}");
    }
}

#[test]
fn a_directory_of_a_repository_uses_the_report_of_the_repository() {
    let program = &PROGRAMS[0];
    let directory = repository(program);
    let path = directory.path();
    let bodies = write_report(path, &program.path("main"));
    let report = path.join(REPORT);
    let value = cli_json(
        &path.join("src"),
        &[
            "diff",
            "-t",
            "main",
            "--coverage",
            report.to_str().expect("UTF-8"),
        ],
    );
    assert_eq!(symbol(&value, "tested")["file"], "main.go");
    assert_eq!(
        symbol(&value, "tested")["uncovered_lines"],
        json!([bodies[2]])
    );
}
