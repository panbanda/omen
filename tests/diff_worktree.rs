//! `omen diff --worktree`: the head is the working tree, thus the result
//! before a commit is the result after it.

#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/programs.rs"]
mod programs;

use std::path::Path;

use fixture::{append, cli_json, commit, git, mcp_call, omen, omen_as};
use programs::{Program, PROGRAMS};
use serde_json::{json, Value};
use tempfile::TempDir;

const DATE: &str = "2024-01-01T12:00:00Z";

/// A repository with one commit on `main`, on the branch `feature`.
fn repository(program: &Program) -> TempDir {
    let directory = TempDir::new().expect("temporary directory");
    let path = directory.path();
    git(path, "ada", DATE, &["init", "--initial-branch", "main"]);
    git(path, "ada", DATE, &["config", "user.name", "ada"]);
    git(
        path,
        "ada",
        DATE,
        &["config", "user.email", "ada@example.com"],
    );
    std::fs::create_dir(path.join("src")).expect("directory");
    for (file, text) in program.base_files() {
        std::fs::write(path.join(file), text).expect("write file");
    }
    std::fs::write(path.join(".gitignore"), "ignored.*\n").expect("write file");
    commit(path, "ada", DATE, "feat: base");
    git(path, "ada", DATE, &["checkout", "-b", "feature"]);
    directory
}

/// The parts of the report that the change gives. The history gives the other
/// parts, and a commit changes the history.
fn facts(mut report: Value) -> Value {
    for file in report["files"].as_array_mut().expect("files") {
        let file = file.as_object_mut().expect("file");
        file.remove("owners");
        file.remove("hotspot");
    }
    let summary = report["summary"].as_object_mut().expect("summary");
    summary.remove("hotspots_touched");
    let keys = [
        "summary",
        "symbols",
        "files",
        "new_findings",
        "security",
        "lines_added",
        "lines_deleted",
        "files_modified",
    ];
    keys.iter()
        .map(|key| (key.to_string(), report[key].take()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[test]
fn the_result_before_the_commit_is_the_result_after_it_in_each_language() {
    for program in PROGRAMS {
        let name = program.name;
        let directory = repository(program);
        let path = directory.path();
        program.change_files(path);
        // One edit has a stage. The other edits and the new files have none.
        git(path, "ada", DATE, &["add", &program.path("main")]);
        std::fs::write(
            path.join(program.path("ignored").replace("src/", "")),
            "x\n",
        )
        .expect("write file");

        let head = cli_json(path, &["diff", "-t", "main"]);
        assert_eq!(head["symbols"], json!([]), "{name}");
        assert_eq!(head.get("worktree"), None, "{name}");

        let before = cli_json(path, &["diff", "-t", "main", "--worktree"]);
        assert_eq!(before["worktree"], true, "{name}");
        assert_eq!(before["commits"], 0, "{name}");
        assert_eq!(before["head"], head["head"], "{name}");
        let arguments = json!({"base": "main", "worktree": true});
        let tool = mcp_call(path, "diff", arguments)["result"].take();
        let gate = omen(path)
            .args(["diff", "-t", "main", "--worktree", "--gate", "error"])
            .output()
            .expect("omen starts");
        assert_eq!(gate.status.code(), Some(2), "{name}");

        commit(path, "ada", DATE, "feat: change");
        let after = facts(cli_json(path, &["diff", "-t", "main"]));
        assert_eq!(after["summary"]["new_complexity"], 2, "{name}");
        assert_eq!(facts(before), after, "{name}");
        assert_eq!(facts(tool), after, "{name}");
    }
}

#[test]
fn the_working_tree_without_an_edit_gives_the_result_of_the_head() {
    let directory = fixture::fixture_repository();
    let path = directory.path();
    let result = |arguments: &[&str]| {
        let mut report = cli_json(path, arguments);
        let report_fields = report.as_object_mut().expect("object");
        report_fields.remove("generated_at");
        report_fields.remove("worktree");
        report
    };
    assert_eq!(
        result(&["diff", "-t", "main", "--worktree"]),
        result(&["diff", "-t", "main"])
    );
}

#[test]
fn each_format_says_that_the_head_is_the_working_tree() {
    let directory = fixture::fixture_repository();
    let path = directory.path();
    append(path, "util.rs", "\npub fn sixth() -> u32 {\n    6\n}\n");
    let text = |format: &str, arguments: &[&str]| {
        let output = omen_as(path, format)
            .args(["diff", "-t", "main"])
            .args(arguments)
            .output()
            .expect("omen starts");
        assert!(output.status.success());
        String::from_utf8(output.stdout).expect("UTF-8")
    };
    let comment = text("markdown", &["--worktree"]);
    assert!(
        comment.contains("with the changes of the working tree.") && comment.contains("sixth"),
        "{comment}"
    );
    assert!(!comment.contains("The hotspots were not read"), "{comment}");
    assert!(!text("markdown", &[]).contains("the working tree."));
    assert!(text("text", &["--worktree"])
        .to_lowercase()
        .contains("worktree"));
    assert!(!text("text", &[]).to_lowercase().contains("worktree"));
}

#[test]
fn the_directory_of_the_path_option_limits_the_working_tree() {
    let directory = fixture::fixture_repository();
    let path = directory.path();
    std::fs::create_dir(path.join("sub")).expect("directory");
    write(path, "sub/a.py", "def one():\n    return 1\n");
    write(path, "b.py", "def two():\n    return 2\n");
    let report = cli_json(&path.join("sub"), &["diff", "-t", "main", "--worktree"]);
    let keys: Vec<&str> = report["symbols"]
        .as_array()
        .expect("symbols")
        .iter()
        .map(|symbol| symbol["key"].as_str().expect("key"))
        .collect();
    assert_eq!(keys, ["a.py#one"]);
}

fn write(repository: &Path, file: &str, text: &str) {
    std::fs::write(repository.join(file), text).expect("write file");
}
