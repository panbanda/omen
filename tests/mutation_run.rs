//! `omen mutation` runs with a test command, and the filters of the mutants.
#![cfg(all(unix, feature = "mutation"))]

use std::collections::BTreeSet;
use std::path::Path;

use assert_cmd::cargo::CommandCargoExt;
use clap::Parser;
use omen::cli::{Cli, Command};
use serde_json::Value;
use tempfile::TempDir;

fn git(directory: &Path, arguments: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(arguments)
        .current_dir(directory)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "{arguments:?}");
}

fn write(directory: &Path, name: &str, content: &str) {
    let path = directory.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// A repository with one commit.
fn repository(files: &[(&str, &str)]) -> TempDir {
    let directory = TempDir::new().unwrap();
    git(directory.path(), &["init", "-q", "-b", "main"]);
    for (name, content) in files {
        write(directory.path(), name, content);
    }
    git(directory.path(), &["add", "."]);
    git(directory.path(), &["commit", "-qm", "first"]);
    directory
}

/// Run the command in this process. The result is the JSON report.
fn run(directory: &Path, arguments: &[&str]) -> omen::core::Result<Value> {
    let line = ["omen", "mutation"].iter().chain(arguments);
    let cli = Cli::try_parse_from(line).unwrap_or_else(|error| panic!("{error}"));
    let Command::Mutation(command) = &cli.command else {
        panic!("not the mutation command");
    };
    let mut output = Vec::new();
    omen::commands::mutation::run(
        &directory.to_path_buf(),
        &omen::config::Config::default(),
        &command.args,
        cli.jobs,
        omen::output::Format::Json,
        &mut output,
    )?;
    Ok(serde_json::from_slice(&output)?)
}

fn error(directory: &Path, arguments: &[&str]) -> String {
    match run(directory, arguments) {
        Ok(report) => panic!("{arguments:?} gives a report: {report:#}"),
        Err(error) => error.to_string(),
    }
}

/// The file, the line, the replacement, and the status of each mutant.
fn mutants(report: &Value) -> BTreeSet<(String, u64, String, String)> {
    let text = |value: &Value| value.as_str().unwrap().to_string();
    let files = report["files"].as_array().unwrap();
    files
        .iter()
        .flat_map(|file| file["mutants"].as_array().unwrap())
        .map(|result| {
            let mutant = &result["mutant"];
            (
                text(&mutant["file_path"]),
                mutant["line"].as_u64().unwrap(),
                text(&mutant["replacement"]),
                text(&result["status"]),
            )
        })
        .collect()
}

fn files(report: &Value) -> BTreeSet<String> {
    mutants(report).into_iter().map(|mutant| mutant.0).collect()
}

const ADD: &str = "def add(a, b):\n    return a + b\n\n\ndef limit():\n    return 41\n";

// ---------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------

#[test]
fn a_test_command_that_fails_on_the_clean_code_stops_the_run() {
    let repository = repository(&[("calc.py", ADD)]);
    let log = repository.path().join(".git/log");
    let command = format!("echo run >> '{}'; echo the-reason; false", log.display());

    let message = error(repository.path(), &["--test-command", &command]);

    assert!(message.contains("the-reason"), "{message}");
    assert!(message.contains("without a mutant"), "{message}");
    assert_eq!(std::fs::read_to_string(log).unwrap(), "run\n");
}

#[test]
fn a_mutant_that_does_not_compile_is_not_a_killed_mutant() {
    let repository = repository(&[("calc.py", ADD)]);
    // The number 41 gives the mutants 42, 40, and 0. The build does not accept 0.
    let test_command = "grep -q 'return 41' calc.py";
    let build_command = "! grep -q 'return 0' calc.py";
    let arguments = ["--operators", "CRR", "--test-command", test_command];

    let without = run(repository.path(), &arguments).unwrap();
    let arguments = [&arguments[..], &["--build-command", build_command]].concat();
    let with = run(repository.path(), &arguments).unwrap();

    assert_eq!(without["summary"]["error"], 0);
    assert_eq!(with["summary"]["error"], 1);
    assert_eq!(
        with["summary"]["killed"].as_u64().unwrap() + 1,
        without["summary"]["killed"].as_u64().unwrap()
    );
    let build_errors: Vec<_> = mutants(&with)
        .into_iter()
        .filter(|mutant| mutant.3 == "build_error")
        .map(|mutant| mutant.2)
        .collect();
    assert_eq!(build_errors, ["0"]);
}

/// Each run of the tests writes its directory and the number of changed files.
#[test]
fn each_worker_has_its_own_copy_with_one_mutant() {
    let content = "def limit():\n    return 41\n";
    let names = ["a.py", "b.py", "c.py", "d.py"];
    let repository = repository(&names.map(|name| (name, content)));
    let mut reports = Vec::new();

    for (option, workers) in [(None, 1), (Some("--jobs=3"), 3)] {
        let log = TempDir::new().unwrap();
        let log = log.path().join("log");
        let command = format!(
            "sleep 0.05; echo \"$PWD $(git status --porcelain | wc -l)\" >> '{}'",
            log.display()
        );
        let mut arguments = vec!["--test-command", &command];
        arguments.extend(option);

        let report = run(repository.path(), &arguments).unwrap();

        let log = std::fs::read_to_string(log).unwrap();
        let runs: Vec<(&str, &str)> = log
            .lines()
            .map(|line| line.rsplit_once(' ').unwrap())
            .collect();
        let total = report["summary"]["total_mutants"].as_u64().unwrap() as usize;
        assert_eq!(runs.len(), total + workers, "{log}");
        assert!(runs.iter().all(|(_, changed)| *changed <= "1"), "{log}");
        let clean = runs.iter().filter(|(_, changed)| *changed == "0").count();
        assert_eq!(clean, workers, "{log}");
        let directories: BTreeSet<&str> = runs.iter().map(|(directory, _)| *directory).collect();
        assert_eq!(directories.len(), workers);
        // The run removes its copies, and it does not write to the checkout.
        assert!(directories
            .iter()
            .all(|directory| !Path::new(directory).exists()));
        assert!(!directories.contains(repository.path().to_str().unwrap()));
        reports.push(mutants(&report));
    }
    assert_eq!(reports[0], reports[1]);
}

#[test]
fn a_project_in_a_subdirectory_can_read_the_files_above_it() {
    let repository = repository(&[("shared/data.txt", "data"), ("app/calc.py", ADD)]);
    let report = run(
        &repository.path().join("app"),
        &["--test-command", "grep -q data ../shared/data.txt"],
    )
    .unwrap();
    assert_eq!(files(&report), BTreeSet::from(["calc.py".to_string()]));
}

// ---------------------------------------------------------------------------
// The tests read each mutant
// ---------------------------------------------------------------------------

/// The line and the status of each mutant, in order.
fn statuses(report: &Value) -> Vec<(u64, String)> {
    let files = report["files"].as_array().unwrap();
    let mut statuses: Vec<_> = files
        .iter()
        .flat_map(|file| file["mutants"].as_array().unwrap())
        .map(|result| {
            (
                result["mutant"]["line"].as_u64().unwrap(),
                result["status"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    statuses.sort();
    statuses
}

/// Python uses a bytecode file when the source has the same size and the same
/// time in whole seconds. The mutants of `a + b` have the same size, and the
/// test command needs much less than one second.
#[test]
fn a_python_test_does_not_read_the_bytecode_of_a_different_mutant() {
    let repository = repository(&[
        (
            "calc.py",
            "def f(a, b):\n    return a + b\n\n\ndef g(a, b):\n    return a * b\n",
        ),
        ("check.py", "import calc\n\nassert calc.f(6, 3) == 9\n"),
    ]);
    let expected: Vec<(u64, String)> = [(2, "killed"), (6, "survived")]
        .into_iter()
        .flat_map(|(line, status)| vec![(line, status.to_string()); 4])
        .collect();
    for jobs in ["--jobs=1", "--jobs=1", "--jobs=1", "--jobs=2"] {
        let report = run(
            repository.path(),
            &[
                "--glob",
                "calc.py",
                "--test-command",
                "env -u PYTHONDONTWRITEBYTECODE python3 check.py",
                jobs,
            ],
        )
        .unwrap();
        assert_eq!(statuses(&report), expected);
    }
}

/// `make` compares the time of a source with the time of its output. It must see
/// each mutant and each restore. The output contains the two sources.
#[test]
fn a_build_tool_sees_each_mutant_and_each_restore() {
    let repository = repository(&[
        ("a.py", "X = 41\n"),
        ("b.py", "Y = 42\n"),
        ("Makefile", "out: a.py b.py\n\tcat a.py b.py > out\n"),
    ]);
    let directory = TempDir::new().unwrap();
    let stale = directory.path().join("stale");
    let test_command = format!(
        "make -s out 2>/dev/null; cat a.py b.py | cmp -s - out || echo x >> '{}'",
        stale.display()
    );
    let report = run(repository.path(), &["--test-command", &test_command]).unwrap();
    assert_eq!(report["summary"]["survived"], 6);
    assert!(!stale.exists());
}

/// A repository with the package `pkg` in `src`, the module `top` at the top, and
/// a virtual environment whose `.pth` file has the line `pth`, in which
/// `CHECKOUT` is the path of the checkout.
fn repository_with_environment(pth: &str, files: &[(&str, &str)]) -> TempDir {
    let mut all = vec![
        (".gitignore", ".venv\n"),
        ("src/pkg/__init__.py", "def f(a, b):\n    return a + b\n"),
    ];
    all.extend(files);
    let repository = repository(&all);
    let status = std::process::Command::new("python3")
        .args(["-m", "venv", "--without-pip", ".venv"])
        .current_dir(repository.path())
        .status()
        .unwrap();
    assert!(status.success());
    let packages = std::fs::read_dir(repository.path().join(".venv/lib"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join("site-packages"))
        .find(|path| path.is_dir())
        .unwrap();
    let checkout = repository.path().canonicalize().unwrap();
    let pth = pth.replace("CHECKOUT", checkout.to_str().unwrap());
    write(&packages, "__editable__.pkg.pth", &pth);
    repository
}

const CHECK: (&str, &str) = (
    "check.py",
    "import pkg\nfrom pkg import f\n\nassert f(6, 3) == 9\n",
);

#[test]
fn the_tests_of_an_editable_installation_import_the_copy() {
    let repository = repository_with_environment("CHECKOUT/src\n", &[CHECK]);
    let python = repository.path().join(".venv/bin/python");
    let absolute = format!("'{}' check.py", python.display());
    for command in [".venv/bin/python check.py", absolute.as_str()] {
        for jobs in ["--jobs=1", "--jobs=2"] {
            let report = run(
                repository.path(),
                &["--glob", "src/**", "--test-command", command, jobs],
            )
            .unwrap();
            assert_eq!(report["summary"]["killed"], 4, "{command}: {report:#}");
            assert_eq!(report["summary"]["survived"], 0);
        }
    }
}

/// Only one of the two files comes from the installation.
#[test]
fn a_part_of_the_code_with_an_editable_installation_is_in_the_score() {
    let repository = repository_with_environment(
        "CHECKOUT/src\n",
        &[
            ("top.py", "def g(a, b):\n    return a + b\n"),
            (
                "check.py",
                "import pkg\nimport top\n\nassert pkg.f(6, 3) == 9\nassert top.g(6, 3) == 9\n",
            ),
        ],
    );
    let report = run(
        repository.path(),
        &[
            "--exclude",
            "check.py",
            "--test-command",
            ".venv/bin/python check.py",
        ],
    )
    .unwrap();
    assert_eq!(files(&report).len(), 2);
    assert_eq!(report["summary"]["killed"], 8, "{report:#}");
}

/// The import hook gives the directory `src/pkg` the name `other`, thus no entry
/// of `PYTHONPATH` can replace it.
#[test]
fn a_run_whose_tests_import_only_the_checkout_gives_no_score() {
    let hook = "import sys, importlib.util as u; F = type('F', (), {'find_spec': staticmethod(lambda name, path=None, target=None, u=u: u.spec_from_file_location(name, 'CHECKOUT/src/pkg/__init__.py') if name == 'other' else None)}); sys.meta_path.append(F)\n";
    let repository = repository_with_environment(
        hook,
        &[("check.py", "import other\n\nassert other.f(6, 3) == 9\n")],
    );
    let message = error(
        repository.path(),
        &[
            "--glob",
            "src/**",
            "--record",
            "--test-command",
            ".venv/bin/python check.py",
        ],
    );
    assert!(message.contains("src/pkg/__init__.py"), "{message}");
    assert!(message.contains("PYTHONPATH=src"), "{message}");
    assert!(!repository.path().join(".omen").exists());
}

/// The option `-I` ignores `PYTHONPATH`, thus omen cannot see the imports.
#[test]
fn a_file_that_no_test_imports_gives_a_warning() {
    let repository = repository_with_environment("CHECKOUT/src\n", &[CHECK]);
    for (command, warns) in [
        (".venv/bin/python -I check.py", true),
        (".venv/bin/python check.py", false),
        ("PYTHONPATH=src python3 check.py", false),
    ] {
        let arguments = ["--glob", "src/**", "--test-command", command];
        let output = omen_mutation_with(repository.path(), &arguments, &[]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let warning = "did not see that the tests import src/pkg/__init__.py";
        assert_eq!(stderr.contains(warning), warns, "{command}: {stderr}");
    }
}

/// The trace of the imports has the name of a module that a user can also have.
#[test]
fn the_sitecustomize_of_the_user_runs() {
    let repository = repository(&[
        ("calc.py", "def f(a, b):\n    return a + b\n"),
        (
            "check.py",
            "import calc, sys\n\nassert calc.f(6, 3) == 9 and sys.of_user == 1\n",
        ),
    ]);
    let own = TempDir::new().unwrap();
    write(
        own.path(),
        "sitecustomize.py",
        "import sys\nsys.of_user = 1\n",
    );
    let output = omen_mutation_with(
        repository.path(),
        &["--glob", "calc.py", "--test-command", "python3 check.py"],
        &[("PYTHONPATH", own.path().to_str().unwrap())],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["killed"], 4);
}

// ---------------------------------------------------------------------------
// Test code
// ---------------------------------------------------------------------------

/// The value 41 is in the code of the product, and the value 42 is in a test.
#[test]
fn a_run_does_not_change_test_code() {
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("Rust", &[
            ("src/lib.rs", "mod checks;\npub fn f() -> i32 { 41 }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { assert_eq!(super::f(), 42); }\n}\n#[cfg(test)]\nmod probes;\n"),
            ("src/probes.rs", "pub fn probe() -> i32 { 42 }\n"),
            ("src/checks.rs", "pub fn check() -> i32 { 41 }\n"),
            ("tests/t.rs", "fn helper() -> i32 { 42 }\n"),
        ]),
        ("Go", &[
            ("a.go", "package a\n\nfunc F() int { return 41 }\n"),
            ("a_test.go", "package a\n\nfunc helper() int { return 42 }\n"),
        ]),
        ("Python", &[("a.py", "X = 41\n"), ("test_a.py", "X = 42\n")]),
        ("JavaScript", &[("a.js", "let x = 41;\n"), ("a.test.js", "let x = 42;\n")]),
        ("TypeScript", &[("a.ts", "let x = 41;\n"), ("a.spec.ts", "let x = 42;\n")]),
        ("JSX", &[("a.jsx", "let x = 41;\n"), ("a.test.jsx", "let x = 42;\n")]),
        ("TSX", &[("a.tsx", "let x = 41;\n"), ("__tests__/a.tsx", "let x = 42;\n")]),
        ("Java", &[
            ("src/main/java/A.java", "class A { int f() { return 41; } }\n"),
            ("src/test/java/ATest.java", "class ATest { int f() { return 42; } }\n"),
        ]),
        ("C#", &[
            ("A.cs", "class A { int F() { return 41; } }\n"),
            ("B.cs", "[TestClass]\nclass B { [TestMethod] public void F() { Check(42); } }\n"),
        ]),
        ("C", &[("a.c", "int f(void) { return 41; }\n"), ("tests/a.c", "int f(void) { return 42; }\n")]),
        ("C++", &[("a.cpp", "int f() { return 41; }\n"), ("a_test.cpp", "int f() { return 42; }\n")]),
        ("Ruby", &[("a.rb", "X = 41\n"), ("a_spec.rb", "X = 42\n")]),
        ("PHP", &[("a.php", "<?php\n$x = 41;\n"), ("tests/ATest.php", "<?php\n$x = 42;\n")]),
        ("Bash", &[("a.sh", "echo $((41 + n))\n"), ("tests/a.sh", "echo $((42 + n))\n")]),
    ];
    for (language, sources) in cases {
        let repository = repository(sources);
        let report = run(
            repository.path(),
            &["--dry-run", "--operators", "CRR", "--exclude", "none"],
        )
        .unwrap();
        let originals: BTreeSet<&str> = report["files"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|file| file["mutants"].as_array().unwrap())
            .map(|result| result["mutant"]["original"].as_str().unwrap())
            .collect();
        assert_eq!(originals, BTreeSet::from(["41"]), "{language}");
    }
}

/// The declaration `#[cfg(test)] mod probes;` is not in a target file.
#[test]
fn a_glob_does_not_make_a_test_module_a_target() {
    let repository = repository(&[
        ("src/lib.rs", "#[cfg(test)]\nmod probes;\n"),
        ("src/probes.rs", "pub fn probe() -> i32 { 42 }\n"),
    ]);
    let report = run(repository.path(), &["--dry-run", "--glob", "src/probes.rs"]).unwrap();
    assert_eq!(report["summary"]["total_mutants"], 0);
}

// ---------------------------------------------------------------------------
// The filters
// ---------------------------------------------------------------------------

#[test]
fn coverage_removes_the_mutants_on_lines_that_no_test_runs() {
    let repository = repository(&[("calc.py", ADD), ("other.py", ADD)]);
    let all = run(repository.path(), &["--dry-run"]).unwrap();
    let directory = TempDir::new().unwrap();
    let report = |name: &str, content: &str| {
        write(directory.path(), name, content);
        directory.path().join(name).display().to_string()
    };
    let covered = report(
        "covered.json",
        r#"{"files": {"calc.py": {"executed_lines": [1, 2, 5], "missing_lines": [6]}}}"#,
    );
    let empty = report(
        "empty.json",
        r#"{"files": {"calc.py": {"executed_lines": [], "missing_lines": [1, 2, 5, 6]}}}"#,
    );

    let with = run(repository.path(), &["--dry-run", "--coverage", &covered]).unwrap();
    let without = run(repository.path(), &["--dry-run", "--coverage", &empty]).unwrap();

    let expected: BTreeSet<_> = mutants(&all)
        .into_iter()
        .filter(|mutant| mutant.0 == "calc.py" && mutant.1 == 2)
        .collect();
    assert!(!expected.is_empty());
    assert_eq!(mutants(&with), expected);
    let removed = mutants(&all).len() - expected.len();
    assert_eq!(with["summary"]["uncovered"], removed);
    assert!(mutants(&without).is_empty());

    let absent = directory.path().join("absent.json").display().to_string();
    let unknown = report("unknown.json", r#"{"lines": []}"#);
    let foreign = report(
        "foreign.json",
        r#"{"files": {"/ci/a.py": {"executed_lines": [1], "missing_lines": []}}}"#,
    );
    for (path, reason) in [
        (&absent, "Failed to read"),
        (&unknown, "not known"),
        (&foreign, "/ci/a.py"),
    ] {
        let message = error(repository.path(), &["--dry-run", "--coverage", path]);
        assert!(message.contains(reason), "{message}");
    }
}

#[test]
fn incremental_has_only_the_mutants_of_changed_files() {
    let repository = repository(&[("calc.py", ADD), ("other.py", ADD)]);
    git(repository.path(), &["checkout", "-qb", "topic"]);
    write(repository.path(), "other.py", &format!("{ADD}\n\nX = 5\n"));
    git(repository.path(), &["commit", "-qam", "second"]);

    let all = run(repository.path(), &["--dry-run"]).unwrap();
    let changed = run(repository.path(), &["--dry-run", "--incremental"]).unwrap();
    let from_head = run(
        repository.path(),
        &["--dry-run", "--incremental", "--base-ref", "HEAD"],
    )
    .unwrap();

    let expected: BTreeSet<_> = mutants(&all)
        .into_iter()
        .filter(|mutant| mutant.0 == "other.py")
        .collect();
    assert_eq!(mutants(&changed), expected);
    let removed = mutants(&all).len() - expected.len();
    assert_eq!(changed["summary"]["unchanged"], removed);
    assert!(mutants(&from_head).is_empty());

    let message = error(
        repository.path(),
        &["--dry-run", "--incremental", "--base-ref", "absent"],
    );
    assert!(message.contains("absent"), "{message}");
    git(repository.path(), &["branch", "-D", "main"]);
    let message = error(repository.path(), &["--dry-run", "--incremental"]);
    assert!(message.contains("default branch"), "{message}");
}

#[test]
fn skip_equivalent_does_not_test_a_mutant_in_a_log_call() {
    let repository = repository(&[(
        "calc.py",
        "def f(a):\n    logger.info('value %d', 41)\n    return a + 7\n",
    )]);
    let arguments = ["--test-command", "true"];
    let all = run(repository.path(), &arguments).unwrap();
    let skipped = run(
        repository.path(),
        &[&arguments[..], &["--skip-equivalent"]].concat(),
    )
    .unwrap();

    let equivalent: BTreeSet<_> = mutants(&skipped)
        .into_iter()
        .filter(|mutant| mutant.3 == "equivalent")
        .collect();
    assert!(!equivalent.is_empty());
    assert!(equivalent.iter().all(|mutant| mutant.1 == 2));
    assert_eq!(skipped["summary"]["equivalent"], equivalent.len());
    assert_eq!(all["summary"]["equivalent"], 0);
    assert_eq!(
        skipped["summary"]["survived"].as_u64().unwrap() as usize + equivalent.len(),
        all["summary"]["survived"].as_u64().unwrap() as usize
    );
}

#[test]
fn an_unknown_operator_is_an_error() {
    let repository = repository(&[("calc.py", ADD)]);
    for names in ["NOPE", "CRR,NOPE", ""] {
        let message = error(repository.path(), &["--dry-run", "--operators", names]);
        assert!(message.contains("SDL"), "{message}");
    }
}

// ---------------------------------------------------------------------------
// The gate and the history
// ---------------------------------------------------------------------------

fn omen_mutation(directory: &Path, arguments: &[&str]) -> std::process::Output {
    let arguments = [&["--test-command", "true"], arguments].concat();
    omen_mutation_with(directory, &arguments, &[])
}

fn omen_mutation_with(
    directory: &Path,
    arguments: &[&str],
    environment: &[(&str, &str)],
) -> std::process::Output {
    #[allow(deprecated)]
    let mut command = std::process::Command::cargo_bin("omen").unwrap();
    command
        .arg("-p")
        .arg(directory)
        .args(["-f", "json", "mutation"])
        .args(arguments)
        .envs(environment.iter().copied())
        .output()
        .unwrap()
}

#[test]
fn a_run_with_a_failed_gate_keeps_its_records() {
    let repository = repository(&[("calc.py", ADD)]);
    let output = omen_mutation(repository.path(), &["--record", "--gate", "error"]);

    assert_eq!(output.status.code(), Some(2));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let history = repository.path().join(".omen/mutation-history.jsonl");
    let records: Vec<Value> = std::fs::read_to_string(history)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(report["summary"]["survived"], records.len());
    assert!(records.iter().all(|record| record["was_killed"] == false));
}

#[test]
fn a_history_that_is_not_writable_does_not_hide_the_gate() {
    let repository = repository(&[("calc.py", ADD), (".omen/mutation-history.jsonl/x", "")]);

    let output = omen_mutation(repository.path(), &["--record", "--gate", "error"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("not in the history"), "{stderr}");
    assert!(stderr.contains("Mutation score"), "{stderr}");

    let output = omen_mutation(repository.path(), &["--record"]);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn the_gate_does_not_fail_a_change_without_mutants() {
    let repository = repository(&[("calc.py", ADD)]);
    let output = omen_mutation(repository.path(), &["--incremental", "--gate", "error"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("does not apply"), "{stderr}");
}

/// Without a tested mutant, the score 0.0 is not a result.
#[test]
fn the_gate_does_not_read_the_score_of_a_run_without_a_tested_mutant() {
    let repository = repository(&[
        (".gitignore", ".omen/\n"),
        ("calc.py", ADD),
        ("log.py", "def f():\n    print(41 + 7)\n"),
    ]);
    let run = |arguments: &[&str]| {
        let output = omen_mutation_with(repository.path(), arguments, &[]);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), stderr)
    };
    // The tests kill each mutant.
    let kill = ["--test-command", "test -z \"$(git status --porcelain)\""];
    let calc = ["--glob", "calc.py", "--gate", "error"];
    let (code, stderr) = run(&[&kill[..], &calc, &["--record"]].concat());
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stderr) = run(&["train"]);
    assert_eq!(code, Some(0), "{stderr}");

    let log = ["--glob", "log.py", "--gate", "error", "--skip-equivalent"];
    for (arguments, reason) in [
        (vec!["--dry-run", "--gate", "error"], "dry run"),
        (
            [&kill[..], &calc, &["--skip-predicted", "0.8"]].concat(),
            "--skip-predicted",
        ),
        ([&kill[..], &log].concat(), "--skip-equivalent"),
    ] {
        let (code, stderr) = run(&arguments);
        assert_eq!(code, Some(0), "{arguments:?}: {stderr}");
        assert!(stderr.contains("does not apply"), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
    }

    // A run in which each mutant is a build error has no good result.
    let build = ["--build-command", kill[1]];
    let (code, stderr) = run(&[&kill[..], &calc, &build].concat());
    assert_eq!(code, Some(2), "{stderr}");
    // One tested mutant is a result.
    let two = ["--exclude", "none", "--skip-equivalent", "--gate", "error"];
    let (code, stderr) = run(&[&["--test-command", "true"], &two[..]].concat());
    assert_eq!(code, Some(2), "{stderr}");
}

#[test]
fn the_gate_fails_when_no_changed_line_has_coverage() {
    let repository = repository(&[("calc.py", ADD)]);
    let directory = TempDir::new().unwrap();
    write(
        directory.path(),
        "empty.json",
        r#"{"files": {"calc.py": {"executed_lines": [], "missing_lines": [1, 2, 5, 6]}}}"#,
    );
    let coverage = directory.path().join("empty.json");
    let arguments = ["--gate", "error", "--coverage", coverage.to_str().unwrap()];
    let output = omen_mutation(repository.path(), &arguments);
    assert_eq!(output.status.code(), Some(2));
}

/// A change of the documentation has no source file, and a file can have no
/// mutant. The score 0.0 is then not a result.
#[test]
fn the_gate_passes_a_scope_without_a_mutant() {
    let repository = repository(&[("calc.py", ADD), ("README.md", "one\n")]);
    write(repository.path(), "README.md", "two\n");
    for filter in [["--changed-since", "HEAD"], ["--glob", "*.md"]] {
        let output = omen_mutation(
            repository.path(),
            &[&["--gate", "error"], &filter[..]].concat(),
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{filter:?}: {stderr}");
        assert!(
            stderr.contains("no source file is in its scope"),
            "{stderr}"
        );
    }

    let without_mutants: &[(&str, &str)] = &[
        ("a.go", "package a\n"),
        ("a.rs", "// text\n"),
        ("a.py", "NAMES = []\n"),
        ("a.ts", "// text\n"),
        ("a.js", "// text\n"),
        ("a.tsx", "// text\n"),
        ("a.jsx", "// text\n"),
        ("A.java", "class A {}\n"),
        ("a.c", "int value;\n"),
        ("a.cpp", "class A {};\n"),
        ("A.cs", "class A {}\n"),
        ("a.rb", "# text\n"),
        ("a.php", "<?php\n"),
        ("a.sh", "# text\n"),
    ];
    for (file, content) in without_mutants {
        write(repository.path(), file, content);
    }
    git(repository.path(), &["add", "."]);
    git(repository.path(), &["commit", "-qm", "second"]);
    for (file, _) in without_mutants {
        let output = omen_mutation(repository.path(), &["--gate", "error", "--glob", file]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{file}: {stderr}");
        assert!(stderr.contains("have no mutant"), "{file}: {stderr}");
    }
}
