//! The options that select files and limits: a directory of a repository as
//! `-p`, a pattern that is not a glob, and a limit that no gate reads.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

fn git(directory: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(arguments)
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git starts");
    assert!(output.status.success(), "{output:?}");
}

fn omen(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_omen"))
        .arg("-p")
        .arg(directory)
        .args(arguments)
        .output()
        .expect("omen starts")
}

fn json(output: &Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).expect("JSON")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const NAME: &str = "caf\u{e9}.py";

/// `sub/café.py` and `top.py` change on the branch `feature`.
fn repository() -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let root = directory.path();
    std::fs::create_dir(root.join("sub")).expect("create");
    for file in [
        Path::new("top.py").to_path_buf(),
        Path::new("sub").join(NAME),
    ] {
        std::fs::write(root.join(file), "def f(x):\n    return x\n").expect("write");
    }
    git(root, &["init", "-q", "--initial-branch", "main"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feat: base"]);
    git(root, &["checkout", "-qb", "feature"]);
    for file in [
        Path::new("top.py").to_path_buf(),
        Path::new("sub").join(NAME),
    ] {
        std::fs::write(
            root.join(file),
            "def f(x):\n    if x:\n        return 2\n    return x\n",
        )
        .expect("write");
    }
    git(root, &["commit", "-qam", "feat: change"]);
    directory
}

#[test]
fn test_changed_since_in_a_directory_keeps_the_changed_file_and_the_gate_fails() {
    let repository = repository();
    let sub = repository.path().join("sub");
    let command = [
        "complexity",
        "--changed-since",
        "main",
        "--max-cyclomatic",
        "1",
    ];
    for reference in [&[][..], &["--ref", "HEAD"]] {
        let mut arguments = vec!["-f", "json"];
        arguments.extend(reference);
        arguments.extend(command);
        let report = json(&omen(&sub, &arguments));
        assert_eq!(report["files"][0]["file"], NAME, "{arguments:?}");
        assert_eq!(report["files"].as_array().expect("files").len(), 1);
        arguments.extend(["--gate", "error"]);
        assert_eq!(omen(&sub, &arguments).status.code(), Some(2));
    }
}

/// The `file` of each row of a list, in its order.
fn files_of(rows: &Value) -> Vec<&str> {
    rows.as_array()
        .expect("a list")
        .iter()
        .map(|row| row["file"].as_str().expect("a file"))
        .collect()
}

/// The risk and the change set of a branch are for the directory of `-p`.
#[test]
fn test_diff_in_a_directory_is_the_diff_of_that_directory() {
    let repository = repository();
    let report = |output: &Output| {
        let mut report = json(output);
        report["generated_at"].take();
        report
    };
    let diff = ["-f", "json", "diff", "-t", "main"];
    let root = report(&omen(repository.path(), &diff));
    assert_eq!(files_of(&root["files"]).len(), 2);
    let sub = repository.path().join("sub");
    let directory = report(&omen(&sub, &diff));
    assert_eq!(files_of(&directory["files"]), [NAME]);
    assert_eq!(files_of(&directory["symbols"]), [NAME]);
    assert_eq!(directory["files_modified"], 1);
    let here = Command::new(env!("CARGO_BIN_EXE_omen"))
        .args(diff)
        .current_dir(&sub)
        .output()
        .expect("omen starts");
    assert_eq!(report(&here), directory);

    // The other commands take the paths and the keys of the result.
    let complexity = json(&omen(&sub, &["-f", "json", "complexity"]));
    assert_eq!(files_of(&complexity["files"]), [NAME]);
    let key = directory["symbols"][0]["key"].as_str().expect("a key");
    assert!(omen(&sub, &["symbol", key]).status.success());

    let text = |format: &str| {
        let output = omen(&sub, &["-f", format, "diff", "-t", "main"]);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).expect("UTF-8")
    };
    let comment = text("markdown");
    assert!(comment.contains(NAME), "{comment}");
    assert!(!comment.contains("top.py"), "{comment}");
    let risk = json(&omen(&sub, &diff));
    let line = format!("Files Modified: {}", risk["files_modified"]);
    assert!(text("text").contains(&line), "{}", text("text"));
}

/// `diff` reads the configuration of the directory, as each other command.
#[test]
fn test_diff_in_a_directory_reads_the_configuration_of_that_directory() {
    let repository = repository();
    let root = repository.path();
    let sub = root.join("sub");
    let changed = |directory: &Path| {
        let report = json(&omen(directory, &["-f", "json", "diff", "-t", "main"]));
        files_of(&report["symbols"])
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let analyzed = |directory: &Path| {
        let report = json(&omen(directory, &["-f", "json", "complexity"]));
        files_of(&report["files"])
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    std::fs::write(root.join("omen.toml"), "exclude = [\"sub/**\", \"*.py\"]\n").expect("write");
    assert_eq!(changed(root), Vec::<String>::new());
    assert_eq!(analyzed(root), changed(root));
    assert_eq!(changed(&sub), [NAME]);
    assert_eq!(analyzed(&sub), changed(&sub));

    std::fs::write(root.join("omen.toml"), "exclude = [\"sub/**\"]\n").expect("write");
    std::fs::write(sub.join("omen.toml"), "exclude = [\"*.py\"]\n").expect("write");
    assert_eq!(changed(root), ["top.py"]);
    assert_eq!(analyzed(root), changed(root));
    assert_eq!(changed(&sub), Vec::<String>::new());
    assert_eq!(analyzed(&sub), changed(&sub));
}

/// The change set of a report has the files and the paths of the other data files.
#[test]
fn test_a_report_of_a_directory_has_the_change_set_of_that_directory() {
    let repository = repository();
    let root = repository.path();
    let sub = root.join("sub");
    let sink = "import os\n\n\ndef g(x):\n    os.system(x)\n";
    for directory in [root, &sub] {
        std::fs::write(directory.join("sink.py"), sink).expect("write");
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "feat: add a sink"]);

    let data = TempDir::new().expect("temporary directory");
    let folder = data.path().to_str().expect("UTF-8");
    let skip = "stubs,churn,defect,changes,tdg,graph,temporal,ownership,repomap,smells,score,trend";
    let output = omen(
        &sub,
        &[
            "--ref", "main", "report", "generate", "--skip", skip, "--data", folder,
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let read = |name: &str| -> Value {
        let text = std::fs::read(data.path().join(name)).expect("a data file");
        serde_json::from_slice(&text).expect("JSON")
    };
    let changes = read("diff.json");
    let names = [NAME, "sink.py"];
    let sorted = |rows: &Value| {
        let mut files: Vec<String> = files_of(rows).into_iter().map(str::to_string).collect();
        files.sort();
        files
    };
    assert_eq!(sorted(&changes["files"]), names);
    assert_eq!(sorted(&changes["symbols"]), names);
    assert_eq!(sorted(&read("complexity.json")["files"]), names);
    assert_eq!(files_of(&changes["security"]["sinks_added"]), ["sink.py"]);
    assert_eq!(files_of(&read("security.json")["sinks"]), ["sink.py"]);
}

#[test]
fn test_a_reference_without_the_directory_is_an_error_that_names_both() {
    let repository = repository();
    let later = repository.path().join("later");
    std::fs::create_dir(&later).expect("create");
    let output = omen(&later, &["--ref", "HEAD", "satd"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("later` does not exist in HEAD"));
}

#[test]
fn test_a_pattern_that_is_not_a_glob_is_an_error() {
    let repository = repository();
    for flag in ["--glob", "--exclude"] {
        let output = omen(repository.path(), &["complexity", flag, "src/{a,b"]);
        assert_eq!(output.status.code(), Some(1), "{flag}");
        assert!(output.stdout.is_empty());
        let message = stderr(&output);
        assert!(
            message.contains(&format!("`{flag} src/{{a,b`")),
            "{message}"
        );
    }
    std::fs::write(
        repository.path().join("omen.toml"),
        "exclude = [\"src/{a,b\"]\n",
    )
    .expect("write");
    let output = omen(repository.path(), &["satd"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("exclude: `src/{a,b`"));
}

#[test]
fn test_a_limit_without_a_gate_gives_a_warning() {
    let repository = repository();
    let path = repository.path();
    for (flag, command) in [
        ("--fail-under", vec!["score", "--fail-under", "90"]),
        (
            "--max-cyclomatic",
            vec!["complexity", "--max-cyclomatic", "1"],
        ),
        (
            "--max-cognitive",
            vec!["complexity", "--max-cognitive", "1"],
        ),
    ] {
        let warning = format!("`{flag}` has no effect without a gate");
        let output = omen(path, &command);
        assert!(output.status.success());
        assert!(stderr(&output).contains(&warning), "{output:?}");
        let mut gated = command.clone();
        gated.extend(["--gate", "warn"]);
        assert!(!stderr(&omen(path, &gated)).contains("has no effect"));
    }
    assert!(!stderr(&omen(path, &["complexity"])).contains("has no effect"));
}
