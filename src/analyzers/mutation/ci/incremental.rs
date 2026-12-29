//! Incremental mutation testing for CI/CD.
//!
//! Filters mutants to only those in files changed since a base reference.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Error, Result};

use super::super::Mutant;

/// Incremental mutation testing filter.
///
/// Filters mutants to only those affecting files that have changed
/// since a base git reference (branch, tag, or commit).
pub struct IncrementalMutation {
    /// Base reference to compare against (e.g., "main", "origin/main").
    base_ref: String,
}

impl IncrementalMutation {
    /// Create a new incremental mutation filter.
    pub fn new(base_ref: &str) -> Self {
        Self {
            base_ref: base_ref.to_string(),
        }
    }

    /// Get the base reference.
    pub fn base_ref(&self) -> &str {
        &self.base_ref
    }

    /// Get the files that changed since the merge base of the base reference
    /// and `HEAD`, from the working tree. A file that git does not track is a
    /// changed file.
    ///
    /// Returns absolute paths to the changed files in `repo_path`.
    pub fn get_changed_files(&self, repo_path: &Path) -> Result<Vec<PathBuf>> {
        if self.base_ref.starts_with('-') {
            return Err(Error::git("base reference must not start with '-'"));
        }
        if self.find_git_root(repo_path).is_none() {
            return Err(Error::git("Not a git repository"));
        }
        let repository = crate::git::GitRepo::open(repo_path)?;
        let merge_base = repository
            .merge_base(&self.base_ref, "HEAD")
            .map_err(|error| {
                Error::git(format!(
                    "No merge base of '{}' and HEAD: {error}. The reference must exist, and a shallow clone must have the history up to the merge base",
                    self.base_ref
                ))
            })?;

        let changed = crate::git::changed_files(repo_path, &merge_base, None)?;
        let untracked = untracked_files(repo_path)?;
        Ok(changed
            .into_iter()
            .chain(untracked)
            .map(|file| repo_path.join(file))
            .collect())
    }

    /// Filter mutants to only those in changed files. A relative path of a
    /// mutant is relative to `repo_path`.
    pub fn filter_to_changes(&self, mutants: Vec<Mutant>, repo_path: &Path) -> Result<Vec<Mutant>> {
        let changed_files: HashSet<PathBuf> = self
            .get_changed_files(repo_path)?
            .into_iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect();

        let filtered = mutants
            .into_iter()
            .filter(|m| {
                repo_path
                    .join(&m.file_path)
                    .canonicalize()
                    .map(|p| changed_files.contains(&p))
                    .unwrap_or(false)
            })
            .collect();

        Ok(filtered)
    }

    /// Get changed line ranges for a specific file.
    ///
    /// Returns a list of (start_line, end_line) tuples representing
    /// the ranges of lines that were changed.
    pub fn get_changed_lines(&self, file: &Path, repo_path: &Path) -> Result<Vec<(u32, u32)>> {
        if self.base_ref.starts_with('-') {
            return Err(Error::git("base reference must not start with '-'"));
        }
        // Get the relative path from repo root
        let relative_path = file
            .strip_prefix(repo_path)
            .unwrap_or(file)
            .to_string_lossy();

        let output = Command::new("git")
            .args([
                "diff",
                "-U0",
                "--end-of-options",
                &self.base_ref,
                "--",
                relative_path.as_ref(),
            ])
            .current_dir(repo_path)
            .output()
            .map_err(|e| Error::git(format!("Failed to run git diff: {}", e)))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Error::git(format!("git diff failed: {}", stderr)));
        }

        let diff_output = String::from_utf8_lossy(&output.stdout);
        let ranges = parse_diff_ranges(&diff_output);

        Ok(ranges)
    }

    /// Filter mutants to only those on changed lines.
    pub fn filter_to_changed_lines(
        &self,
        mutants: Vec<Mutant>,
        repo_path: &Path,
    ) -> Result<Vec<Mutant>> {
        // Group mutants by file
        let mut by_file: std::collections::HashMap<PathBuf, Vec<Mutant>> =
            std::collections::HashMap::new();
        for mutant in mutants {
            by_file
                .entry(mutant.file_path.clone())
                .or_default()
                .push(mutant);
        }

        let mut filtered = Vec::new();

        for (file, file_mutants) in by_file {
            let ranges = match self.get_changed_lines(&file, repo_path) {
                Ok(r) => r,
                Err(_) => continue, // Skip files we can't get diff info for
            };

            for mutant in file_mutants {
                if ranges
                    .iter()
                    .any(|&(start, end)| mutant.line >= start && mutant.line <= end)
                {
                    filtered.push(mutant);
                }
            }
        }

        Ok(filtered)
    }

    /// Find the git root directory from a given path.
    fn find_git_root(&self, path: &Path) -> Option<PathBuf> {
        let mut current = path.to_path_buf();
        loop {
            if current.join(".git").exists() {
                return Some(current);
            }
            if !current.pop() {
                return None;
            }
        }
    }
}

/// The files in `directory` that git does not track and does not ignore. The
/// paths are from the directory.
fn untracked_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .current_dir(directory)
        .output()
        .map_err(|error| Error::git(format!("Failed to run git ls-files: {error}")))?;
    if !output.status.success() {
        return Err(Error::git(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(crate::git::paths_from_git(&output.stdout))
}

/// Parse git diff output to extract changed line ranges.
///
/// Parses the @@ hunk headers to extract the line ranges.
fn parse_diff_ranges(diff_output: &str) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();

    for line in diff_output.lines() {
        if line.starts_with("@@") {
            if let Some(range) = parse_hunk_header(line) {
                ranges.push(range);
            }
        }
    }

    ranges
}

/// Parse a single hunk header like "@@ -1,3 +1,4 @@" to extract the new line range.
fn parse_hunk_header(header: &str) -> Option<(u32, u32)> {
    // Find the +start,count or +start portion
    for part in header.split_whitespace() {
        if let Some(range_str) = part.strip_prefix('+') {
            let (start, count) = if let Some(comma_pos) = range_str.find(',') {
                let start: u32 = range_str[..comma_pos].parse().ok()?;
                let count: u32 = range_str[comma_pos + 1..].parse().ok()?;
                (start, count)
            } else {
                let start: u32 = range_str.parse().ok()?;
                (start, 1)
            };

            // Handle the case where count is 0 (deletion only, no new lines)
            if count == 0 {
                return None;
            }

            return Some((start, start + count - 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    fn init_git_repo(path: &Path) {
        StdCommand::new("git")
            .args(["init"])
            .current_dir(path)
            .output()
            .expect("failed to init git repo");
        StdCommand::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(path)
            .output()
            .expect("failed to set git email");
        StdCommand::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(path)
            .output()
            .expect("failed to set git name");
    }

    fn make_commit(path: &Path, message: &str) {
        StdCommand::new("git")
            .args(["add", "."])
            .current_dir(path)
            .output()
            .expect("failed to add files");
        StdCommand::new("git")
            .args(["commit", "-m", message, "--allow-empty"])
            .current_dir(path)
            .output()
            .expect("failed to commit");
    }

    #[test]
    fn test_incremental_new() {
        let inc = IncrementalMutation::new("main");
        assert_eq!(inc.base_ref(), "main");
    }

    #[test]
    fn test_get_changed_files_not_git_repo() {
        let temp = tempfile::tempdir().unwrap();
        let inc = IncrementalMutation::new("main");

        let result = inc.get_changed_files(temp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_get_changed_files_invalid_ref() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        std::fs::write(temp.path().join("file.rs"), "fn main() {}").unwrap();
        make_commit(temp.path(), "initial");

        let inc = IncrementalMutation::new("nonexistent-branch");
        let result = inc.get_changed_files(temp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_get_changed_files_rejects_option_like_ref() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "initial");

        let result = IncrementalMutation::new("--output=stolen").get_changed_files(temp.path());

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("must not start with '-'"));
    }

    #[test]
    fn test_get_changed_files_with_changes() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create initial commit
        std::fs::write(temp.path().join("file.rs"), "fn main() {}").unwrap();
        make_commit(temp.path(), "initial");

        // Create a branch to compare against
        StdCommand::new("git")
            .args(["branch", "base"])
            .current_dir(temp.path())
            .output()
            .expect("failed to create branch");

        // Make a change
        std::fs::write(
            temp.path().join("file.rs"),
            "fn main() { println!(\"hello\"); }",
        )
        .unwrap();

        let inc = IncrementalMutation::new("base");
        let result = inc.get_changed_files(temp.path()).unwrap();

        assert_eq!(result.len(), 1);
        assert!(result[0].ends_with("file.rs"));
    }

    #[test]
    fn test_filter_to_changes_in_a_subdirectory_keeps_the_changed_file() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let sub = temp.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file = sub.join("caf\u{e9}.rs");
        std::fs::write(&file, "fn a() {}").unwrap();
        make_commit(temp.path(), "initial");
        std::fs::write(&file, "fn a() { 1; }").unwrap();

        let mutant = Mutant::new("1", file, "CRR", 1, 1, "1", "0", "desc", (0, 1));
        let inc = IncrementalMutation::new("HEAD");
        assert_eq!(inc.filter_to_changes(vec![mutant], &sub).unwrap().len(), 1);
    }

    #[test]
    fn test_get_changed_files_no_changes() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        std::fs::write(temp.path().join("file.rs"), "fn main() {}").unwrap();
        make_commit(temp.path(), "initial");

        let inc = IncrementalMutation::new("HEAD");
        let result = inc.get_changed_files(temp.path()).unwrap();

        assert!(result.is_empty());
    }

    #[test]
    fn test_filter_to_changes() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create two files
        std::fs::write(temp.path().join("changed.rs"), "fn a() {}").unwrap();
        std::fs::write(temp.path().join("unchanged.rs"), "fn b() {}").unwrap();
        make_commit(temp.path(), "initial");

        // Create base branch
        StdCommand::new("git")
            .args(["branch", "base"])
            .current_dir(temp.path())
            .output()
            .unwrap();

        // Modify only one file
        std::fs::write(temp.path().join("changed.rs"), "fn a() { changed }").unwrap();

        let mutants = vec![
            Mutant::new(
                "1",
                temp.path().join("changed.rs"),
                "CRR",
                1,
                1,
                "1",
                "0",
                "desc",
                (0, 1),
            ),
            Mutant::new(
                "2",
                temp.path().join("unchanged.rs"),
                "CRR",
                1,
                1,
                "1",
                "0",
                "desc",
                (0, 1),
            ),
        ];

        let inc = IncrementalMutation::new("base");
        let filtered = inc.filter_to_changes(mutants, temp.path()).unwrap();

        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].file_path.ends_with("changed.rs"));
    }

    #[test]
    fn test_a_file_with_changes_in_a_subdirectory() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let project = temp.path().join("app");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("old.py"), "a = 1").unwrap();
        make_commit(temp.path(), "initial");
        StdCommand::new("git")
            .args(["branch", "base"])
            .current_dir(temp.path())
            .output()
            .unwrap();
        std::fs::write(project.join("caf\u{e9}.py"), "a = 1").unwrap();
        make_commit(temp.path(), "second");
        std::fs::write(project.join("untracked.py"), "a = 1").unwrap();

        // The paths of the mutants are relative to the project, and the
        // working directory of the process is a different directory.
        let mutants = ["old.py", "caf\u{e9}.py", "untracked.py"]
            .map(|name| Mutant::new(name, name, "CRR", 1, 5, "1", "0", "", (4, 5)))
            .to_vec();
        let kept = IncrementalMutation::new("base")
            .filter_to_changes(mutants, &project)
            .unwrap();

        let ids: Vec<_> = kept.iter().map(|mutant| mutant.id.as_str()).collect();
        assert_eq!(ids, ["caf\u{e9}.py", "untracked.py"]);
    }

    /// A change on the base branch after the merge base is not a change of
    /// this branch.
    #[test]
    fn test_a_change_of_the_base_branch_is_not_a_change() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        std::fs::write(temp.path().join("a.py"), "a = 1").unwrap();
        make_commit(temp.path(), "initial");
        let git = |arguments: &[&str]| {
            let status = StdCommand::new("git")
                .args(arguments)
                .current_dir(temp.path())
                .status()
                .unwrap();
            assert!(status.success(), "{arguments:?}");
        };
        git(&["branch", "topic"]);
        git(&["branch", "-M", "base"]);
        std::fs::write(temp.path().join("a.py"), "a = 2").unwrap();
        make_commit(temp.path(), "base only");
        git(&["checkout", "-q", "topic"]);

        let changed = IncrementalMutation::new("base")
            .get_changed_files(temp.path())
            .unwrap();

        assert!(changed.is_empty(), "{changed:?}");
    }

    #[test]
    fn test_parse_hunk_header_simple() {
        let result = parse_hunk_header("@@ -1 +1 @@");
        assert_eq!(result, Some((1, 1)));
    }

    #[test]
    fn test_parse_hunk_header_with_count() {
        let result = parse_hunk_header("@@ -1,3 +1,5 @@");
        assert_eq!(result, Some((1, 5)));
    }

    #[test]
    fn test_parse_hunk_header_deletion_only() {
        // When count is 0, no new lines were added
        let result = parse_hunk_header("@@ -1,3 +1,0 @@");
        assert_eq!(result, None);
    }

    #[test]
    fn test_parse_diff_ranges() {
        let diff = r#"diff --git a/file.rs b/file.rs
index abc123..def456 100644
--- a/file.rs
+++ b/file.rs
@@ -1,3 +1,4 @@
 fn main() {
+    println!("hello");
 }
@@ -10,2 +11,5 @@
 fn other() {
"#;
        let ranges = parse_diff_ranges(diff);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0], (1, 4));
        assert_eq!(ranges[1], (11, 15));
    }

    #[test]
    fn test_get_changed_lines() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create initial file
        std::fs::write(
            temp.path().join("file.rs"),
            "line1\nline2\nline3\nline4\nline5\n",
        )
        .unwrap();
        make_commit(temp.path(), "initial");

        // Create base branch
        StdCommand::new("git")
            .args(["branch", "base"])
            .current_dir(temp.path())
            .output()
            .unwrap();

        // Modify line 3
        std::fs::write(
            temp.path().join("file.rs"),
            "line1\nline2\nmodified\nline4\nline5\n",
        )
        .unwrap();

        let inc = IncrementalMutation::new("base");
        let ranges = inc
            .get_changed_lines(&temp.path().join("file.rs"), temp.path())
            .unwrap();

        // Should have at least one range that includes line 3
        assert!(!ranges.is_empty());
    }

    #[test]
    fn test_filter_to_changed_lines() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create initial file with 5 lines
        std::fs::write(
            temp.path().join("file.rs"),
            "line1\nline2\nline3\nline4\nline5\n",
        )
        .unwrap();
        make_commit(temp.path(), "initial");

        // Create base branch
        StdCommand::new("git")
            .args(["branch", "base"])
            .current_dir(temp.path())
            .output()
            .unwrap();

        // Modify line 3
        std::fs::write(
            temp.path().join("file.rs"),
            "line1\nline2\nmodified3\nline4\nline5\n",
        )
        .unwrap();

        let mutants = vec![
            Mutant::new(
                "1",
                temp.path().join("file.rs"),
                "CRR",
                1,
                1,
                "1",
                "0",
                "line 1",
                (0, 5),
            ),
            Mutant::new(
                "2",
                temp.path().join("file.rs"),
                "CRR",
                3,
                1,
                "1",
                "0",
                "line 3",
                (12, 17),
            ),
            Mutant::new(
                "3",
                temp.path().join("file.rs"),
                "CRR",
                5,
                1,
                "1",
                "0",
                "line 5",
                (30, 35),
            ),
        ];

        let inc = IncrementalMutation::new("base");
        let filtered = inc.filter_to_changed_lines(mutants, temp.path()).unwrap();

        // Only mutant on line 3 should be included
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].line, 3);
    }

    #[test]
    fn test_find_git_root() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        let subdir = temp.path().join("src").join("module");
        std::fs::create_dir_all(&subdir).unwrap();

        let inc = IncrementalMutation::new("main");
        let root = inc.find_git_root(&subdir);

        assert!(root.is_some());
        assert_eq!(root.unwrap(), temp.path());
    }

    #[test]
    fn test_find_git_root_not_found() {
        let temp = tempfile::tempdir().unwrap();
        // Don't init git

        let inc = IncrementalMutation::new("main");
        let root = inc.find_git_root(temp.path());

        assert!(root.is_none());
    }
}
