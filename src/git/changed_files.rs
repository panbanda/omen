//! The files that changed between two commits.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Error, Result};

/// The files that changed between `base` and `target`. Without a target, the
/// files that changed between `base` and the working tree, with the files that
/// git does not track and does not ignore: they are new since each commit.
///
/// Only the files in `directory` count, and their paths are from it. A file
/// that the change deletes is not in the list.
pub fn changed_files(directory: &Path, base: &str, target: Option<&str>) -> Result<Vec<PathBuf>> {
    if base.starts_with('-') || target.is_some_and(|target| target.starts_with('-')) {
        return Err(Error::git(
            "changed-since reference must not start with '-'",
        ));
    }

    // Without `-z`, git quotes a name that is not ASCII.
    let output = Command::new("git")
        .args([
            "diff",
            "--name-only",
            "--diff-filter=ACMR",
            "--relative",
            "-z",
            "--end-of-options",
        ])
        .arg(base)
        .args(target)
        .arg("--")
        .current_dir(directory)
        .output()
        .map_err(Error::Io)?;

    if !output.status.success() {
        return Err(Error::git(format!(
            "failed to list files changed since {base}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    let mut paths = paths_from_git(&output.stdout);
    if target.is_none() {
        paths.extend(untracked_files(directory)?);
    }
    Ok(paths)
}

/// The files in `directory` that git does not track and does not ignore. The
/// paths are from the directory.
fn untracked_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .current_dir(directory)
        .output()
        .map_err(Error::Io)?;
    if !output.status.success() {
        return Err(Error::git(format!(
            "failed to list the files that git does not track: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(paths_from_git(&output.stdout))
}

/// The paths in the output of a git command with `-z`, which puts a zero byte
/// after each path.
fn paths_from_git(output: &[u8]) -> Vec<PathBuf> {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(path_from_git)
        .collect()
}

/// A path that git writes with `-z`: the bytes of the name, without a change.
fn path_from_git(name: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(name))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(name).as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(directory: &Path, arguments: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(arguments)
            .current_dir(directory)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("git starts");
        assert!(status.success());
    }

    /// A new file is a part of the change before `git add` and after it.
    #[test]
    fn a_file_that_git_does_not_track_changed_in_the_working_tree() {
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.py\n").unwrap();
        git(root, &["init", "-q"]);
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
        for name in ["top.py", "ignored.py", "sub/caf\u{e9} new.py"] {
            std::fs::write(root.join(name), "x = 1\n").unwrap();
        }

        let sorted = |directory: &Path, target| {
            let mut files = changed_files(directory, "HEAD", target).unwrap();
            files.sort();
            files
        };
        let all = ["sub/caf\u{e9} new.py", "top.py"].map(PathBuf::from);
        assert_eq!(sorted(root, None), all);
        assert_eq!(sorted(&sub, None), [PathBuf::from("caf\u{e9} new.py")]);
        assert!(sorted(root, Some("HEAD")).is_empty());
        git(root, &["add", "."]);
        assert_eq!(sorted(root, None), all);
    }

    #[test]
    fn the_paths_are_from_the_directory_and_keep_their_names() {
        let repository = tempfile::tempdir().unwrap();
        let root = repository.path();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let names = ["caf\u{e9}.py", "a b.py", "tab\t.py", "old.py"];
        for name in names {
            std::fs::write(sub.join(name), "x = 1\n").unwrap();
        }
        std::fs::write(root.join("top.py"), "x = 1\n").unwrap();
        git(root, &["init", "-q"]);
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "base"]);
        for name in &names[..3] {
            std::fs::write(sub.join(name), "x = 2\n").unwrap();
        }
        std::fs::write(root.join("top.py"), "x = 2\n").unwrap();
        std::fs::remove_file(sub.join("old.py")).unwrap();

        let mut changed = changed_files(&sub, "HEAD", None).unwrap();
        changed.sort();
        assert_eq!(
            changed,
            ["a b.py", "caf\u{e9}.py", "tab\t.py"].map(PathBuf::from)
        );
        let mut changed = changed_files(root, "HEAD", None).unwrap();
        changed.sort();
        assert_eq!(
            changed,
            ["sub/a b.py", "sub/caf\u{e9}.py", "sub/tab\t.py", "top.py"].map(PathBuf::from)
        );
        git(root, &["commit", "-qam", "change"]);
        assert_eq!(
            changed_files(&sub, "HEAD~1", Some("HEAD")).unwrap().len(),
            3
        );
    }
}
