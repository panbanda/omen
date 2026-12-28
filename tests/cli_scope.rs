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

/// The risk and the change set of a branch are for the full repository.
#[test]
fn test_diff_in_a_directory_is_the_diff_of_the_repository() {
    let repository = repository();
    let report = |output: &Output| {
        let mut report = json(output);
        report["generated_at"].take();
        report
    };
    let diff = ["-f", "json", "diff", "-t", "main"];
    let root = report(&omen(repository.path(), &diff));
    assert_eq!(root["symbols"].as_array().expect("symbols").len(), 2);
    let sub = repository.path().join("sub");
    assert_eq!(report(&omen(&sub, &diff)), root);
    let here = Command::new(env!("CARGO_BIN_EXE_omen"))
        .args(diff)
        .current_dir(&sub)
        .output()
        .expect("omen starts");
    assert_eq!(report(&here), root);
    for format in ["markdown", "text"] {
        let of = |path: &Path| {
            let output = omen(path, &["-f", format, "diff", "-t", "main"]);
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).expect("UTF-8");
            let lines = text.lines().filter(|line| !line.contains("Generated At"));
            lines.map(str::to_string).collect::<Vec<_>>()
        };
        assert_eq!(of(&sub), of(repository.path()), "{format}");
    }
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
