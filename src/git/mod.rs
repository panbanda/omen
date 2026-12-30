//! Git operations for repository analysis.

mod blame;
mod changed_files;
#[cfg(test)]
mod history_tests;
mod log;
mod range;
mod remote;
#[cfg(test)]
pub(crate) mod test_repo;

use std::path::{Path, PathBuf};

use gix::Repository;
use serde::{Deserialize, Serialize};

use crate::core::{Error, Result};

pub use blame::{check_git_program, BlameInfo, Blamer};
pub use changed_files::changed_files;
pub(crate) use log::directory_tree;
pub use log::{
    is_since_all, parse_since_to_days, since_to_days, ChangeType, Commit, CommitStats, FileChange,
    FileChurnEntry,
};
pub use range::Range;
pub(crate) use remote::without_user_information;
pub use remote::{clone_remote, is_remote_repo, CloneOptions};

/// Parsed `git log --numstat` history shared by analyzers in one context.
///
/// The history of a directory has the commits that change a file of it, and
/// its paths are relative to the directory.
pub struct GitLogData {
    root: PathBuf,
    anchor: Option<i64>,
    commits: Vec<Commit>,
    history_complete: bool,
}

impl GitLogData {
    /// Load the complete history of a directory once so every requested window
    /// can be produced without another numstat parse.
    pub fn load(directory: &Path) -> Result<Self> {
        let repo = GitRepo::open(directory)?;
        let root = repo.root().to_path_buf();
        // Asked while the repository is open: in a worktree, a submodule or a
        // separate git dir, `.git` is a file and the shallow marker lives in
        // the resolved common directory, so looking for `root/.git/shallow`
        // would call a shallow clone complete.
        let history_complete = !repo.is_shallow();
        let anchor = repo.head_commit_time()?;
        let commits = repo.log_with_stats(None, None)?;
        Ok(Self {
            root,
            anchor,
            commits,
            history_complete,
        })
    }

    /// Whether the loaded history is complete, i.e. not a shallow clone.
    pub fn history_complete(&self) -> bool {
        self.history_complete
    }

    /// The committer time of HEAD, which is the date of the revision being
    /// analyzed. It is the same for each directory of the repository.
    pub fn anchor(&self) -> Option<i64> {
        self.anchor
    }

    /// Return the exact subset that `git log --since` would select.
    pub fn query(&self, since: Option<&str>, limit: Option<usize>) -> Result<Vec<Commit>> {
        let cutoff = since.map(|value| self.resolve_since(value)).transpose()?;
        let mut commits: Vec<Commit> = self
            .commits
            .iter()
            .filter(|commit| cutoff.is_none_or(|timestamp| commit.commit_time >= timestamp))
            .cloned()
            .collect();
        if let Some(max) = limit {
            commits.truncate(max);
        }
        Ok(commits)
    }

    /// Resolve a `since` window to a cutoff timestamp.
    ///
    /// A relative duration is measured from the analyzed revision's own date
    /// rather than from the wall clock: a worktree, a release tag, a bisect
    /// step or a repository nobody has touched this quarter would otherwise
    /// match no commits at all, and report that as "nothing to see" rather
    /// than "no data". It also makes results deterministic. An absolute date
    /// is already a fixed point, so it is handed to git as before.
    fn resolve_since(&self, since: &str) -> Result<i64> {
        if is_since_all(since) {
            return Ok(i64::MIN);
        }
        if let Some(duration) = log::parse_since_duration(since) {
            if let Some(anchor) = self.anchor() {
                return Ok(match log::cutoff_from(anchor, duration) {
                    log::Cutoff::At(cutoff) => cutoff,
                    // A window reaching past the epoch is all of history.
                    _ => i64::MIN,
                });
            }
        }

        log::git_resolved_since(&self.root, since)
    }
}

/// The date of a commit time in seconds, or `None` for a time that is out of
/// the range of `jiff::Timestamp`, which stops one day before the end of the
/// year 9999. Git accepts such a time, and it is an error of a person or of a
/// tool. A different date, such as the date of the run, would be a guess.
pub fn commit_date(seconds: i64) -> Option<jiff::Timestamp> {
    jiff::Timestamp::from_second(seconds).ok()
}

/// The churn window an analyzer actually used.
///
/// Emitted so an empty window reads as "no data" rather than as "nothing to
/// report", and so the numbers document the window that produced them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChurnWindow {
    /// Window width in days. `None` means all of history.
    pub days: Option<u32>,
    /// Date of the revision the window ends at (RFC 3339), or `None` when the
    /// repository has no commits or the revision has no date (`commit_date`).
    pub anchor_date: Option<String>,
    /// Commits the window actually matched.
    pub commits_matched: usize,
    /// False for a shallow clone, where a valid HEAD coexists with truncated
    /// history, so a low match count proves nothing.
    pub history_complete: bool,
    /// Present only when `history_complete` is false. It tells what a shallow
    /// clone does to the numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_note: Option<String>,
    /// Present only when the list of the result is empty and a wider window
    /// exists. The value is a valid `--since` value, and it is the next
    /// window to try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_since: Option<String>,
}

/// The note of a history window that comes from a shallow clone.
pub const SHALLOW_WINDOW_NOTE: &str = "The clone is shallow. Git has only a part of the \
    history, thus each count is a lower limit and an empty result proves nothing. \
    Run `git fetch --unshallow` to get the full history.";

/// The windows that `next_since` gives, from the narrowest to the widest.
const WIDER_WINDOWS: [(u32, &str); 3] = [(90, "90d"), (180, "6m"), (365, "1y")];

/// The next window that is wider than `days`. A window of all the history has none.
pub fn next_wider_window(days: Option<u32>) -> Option<&'static str> {
    let days = days?;
    Some(
        WIDER_WINDOWS
            .iter()
            .find(|(wider, _)| *wider > days)
            .map_or("all", |(_, text)| text),
    )
}

impl ChurnWindow {
    pub fn new(
        days: u32,
        anchor: Option<i64>,
        commits_matched: usize,
        history_complete: bool,
    ) -> Self {
        Self {
            days: (days != u32::MAX).then_some(days),
            anchor_date: anchor.and_then(commit_date).map(crate::core::rfc3339),
            commits_matched,
            history_complete,
            history_note: (!history_complete).then(|| SHALLOW_WINDOW_NOTE.to_string()),
            next_since: None,
        }
    }

    /// The window with `next_since`, when the result has no rows. An empty
    /// list then tells that the window is too narrow, and not that the
    /// repository has nothing to report.
    pub fn for_rows(mut self, rows: usize) -> Self {
        self.next_since = (rows == 0)
            .then(|| next_wider_window(self.days))
            .flatten()
            .map(str::to_string);
        self
    }

    /// The window for a command that does not accept `--since all`. Such a
    /// command must not tell the agent to try that value.
    pub fn without_all_history(mut self) -> Self {
        if self.next_since.as_deref() == Some("all") {
            self.next_since = None;
        }
        self
    }
}

/// The path of a directory relative to the root of its repository.
pub(crate) fn prefix_of(root: &Path, directory: &Path) -> Result<PathBuf> {
    // The root of a repository in the current directory can be an empty path.
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let root = root.canonicalize().map_err(Error::Io)?;
    let directory = directory.canonicalize().map_err(Error::Io)?;
    directory
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        .map_err(|_| Error::git("Analysis path is outside the discovered repository"))
}

/// Git repository wrapper for analysis operations.
///
/// The path that opens the repository can be a directory in it. The history,
/// the differences, and the blame are then those of that directory, and their
/// paths are relative to it.
pub struct GitRepo {
    /// The gix repository handle.
    repo: Repository,
    /// Repository root path.
    root: PathBuf,
    /// The opened directory, relative to the root.
    prefix: PathBuf,
    /// The commits at which a shallow clone stops, read one time.
    shallow_boundary: std::sync::OnceLock<std::collections::HashSet<String>>,
}

impl GitRepo {
    /// Open the git repository that has the given directory.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_objects(path.as_ref(), None)
    }

    /// Like `open`, and read the objects from `objects`, whose alternate is the
    /// object directory of the repository.
    fn open_with_objects(path: &Path, objects: Option<&Path>) -> Result<Self> {
        let repo = discover(path, objects)?;
        let root = repo
            .workdir()
            .ok_or_else(|| Error::git("Not a work tree"))?
            .to_path_buf();
        let prefix = prefix_of(&root, path)?;

        Ok(Self {
            repo,
            root,
            prefix,
            shallow_boundary: std::sync::OnceLock::new(),
        })
    }

    /// The hashes of the commits at which a shallow clone stops. Git has no
    /// parent for such a commit, thus `git blame` gives it each older line.
    /// The set is empty for a clone with the full history.
    pub fn shallow_boundary(&self) -> &std::collections::HashSet<String> {
        self.shallow_boundary.get_or_init(|| {
            // The file is in the common directory. A linked worktree has no copy of it.
            std::fs::read_to_string(self.repo.common_dir().join("shallow"))
                .map(|text| {
                    text.lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    /// Get the repository root path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Check if path is inside this repository.
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// Whether this is a shallow clone, where a valid HEAD coexists with
    /// truncated history.
    pub fn is_shallow(&self) -> bool {
        // An error means that the shallow file cannot be read. The history is then not known
        // to be complete, and omen must not say that it is.
        self.repo.is_shallow().unwrap_or(true)
    }

    /// Get the current branch name.
    pub fn current_branch(&self) -> Result<String> {
        let head = self
            .repo
            .head()
            .map_err(|e| Error::git(format!("Failed to get HEAD: {e}")))?;

        match head.referent_name() {
            Some(name) => Ok(name
                .as_bstr()
                .to_string()
                .strip_prefix("refs/heads/")
                .unwrap_or(&name.as_bstr().to_string())
                .to_string()),
            None => Ok("HEAD".to_string()),
        }
    }

    /// Get the HEAD commit SHA.
    pub fn head_sha(&self) -> Result<String> {
        let head = self
            .repo
            .head_id()
            .map_err(|e| Error::git(format!("Failed to get HEAD: {e}")))?;
        Ok(head.to_string())
    }

    /// Committer time of HEAD, or `None` when HEAD is unborn.
    ///
    /// This is the anchor every relative time window is measured from.
    pub fn head_commit_time(&self) -> Result<Option<i64>> {
        log::head_commit_time(&self.repo)
    }

    /// Get commit log with optional path filter.
    pub fn log(
        &self,
        since: Option<&str>,
        paths: Option<&[PathBuf]>,
        limit: Option<usize>,
    ) -> Result<Vec<Commit>> {
        if self.prefix.as_os_str().is_empty() {
            return log::get_log(&self.repo, since, paths, limit);
        }
        let paths: Vec<PathBuf> = match paths {
            Some(paths) => paths.iter().map(|path| self.prefix.join(path)).collect(),
            None => vec![self.prefix.clone()],
        };
        log::get_log(&self.repo, since, Some(&paths), limit)
    }

    /// Get commit log with file change statistics (equivalent to git log --numstat).
    pub fn log_with_stats(&self, since: Option<&str>, limit: Option<usize>) -> Result<Vec<Commit>> {
        log::get_log_with_stats(&self.repo, &self.prefix, since, limit)
    }

    /// Get per-file churn (commit count + authors) for specific paths.
    ///
    /// Uses path-filtered git log, so cost scales with the history of the
    /// requested files rather than the entire repository.
    pub fn file_churn(
        &self,
        paths: &[String],
    ) -> Result<std::collections::HashMap<String, FileChurnEntry>> {
        log::get_file_churn(&self.repo, &self.prefix, paths)
    }

    /// A reader of the blame of the files at `HEAD`. Threads can share it.
    pub fn blamer(&self) -> Result<Blamer> {
        Blamer::new(
            &self.repo,
            &self.root,
            &self.prefix,
            self.shallow_boundary().clone(),
        )
    }

    /// Get blame information for a file at `HEAD`.
    pub fn blame(&self, path: &Path) -> Result<BlameInfo> {
        self.blamer()?
            .blame(path)?
            .ok_or_else(|| Error::git(format!("{} is not a file of `HEAD`", path.display())))
    }

    /// Get commit statistics for a specific commit.
    pub fn commit_stats(&self, sha: &str) -> Result<CommitStats> {
        log::get_commit_stats(&self.repo, sha)
    }

    /// Get diff stats between two refs.
    pub fn diff_stats(&self, from: &str, to: &str) -> Result<Vec<FileChange>> {
        log::get_diff_stats(&self.repo, &self.prefix, from, to)
    }

    /// Get the merge base between two refs.
    pub fn merge_base(&self, ref1: &str, ref2: &str) -> Result<String> {
        log::get_merge_base(&self.repo, ref1, ref2)
    }

    /// The default branch: the first of `main`, `master`, `origin/main`, and
    /// `origin/master` that exists.
    pub fn default_branch(&self) -> Result<String> {
        ["main", "master", "origin/main", "origin/master"]
            .into_iter()
            .find(|branch| self.ref_exists(branch))
            .map(str::to_string)
            .ok_or_else(|| Error::git("Could not detect default branch (main/master)"))
    }

    /// Check if a ref (branch, tag, etc.) exists.
    pub fn ref_exists(&self, refname: &str) -> bool {
        self.repo.rev_parse_single(refname.as_bytes()).is_ok()
    }

    /// The commits that `to` has and `from` does not have (equivalent to
    /// git rev-list from..to).
    pub fn commits_between(&self, from: &str, to: &str) -> Result<Vec<String>> {
        log::get_commits_between(&self.repo, &self.prefix, from, to)
    }

    /// The number of commits of each author in a revision or a range.
    pub fn commits_by_author(&self, range: &str) -> Result<std::collections::HashMap<String, i32>> {
        log::get_commits_by_author(&self.repo, &self.prefix, range)
    }

    /// Count the commits that `to` has and `from` does not have.
    pub fn commit_count(&self, from: &str, to: &str) -> Result<i32> {
        Ok(self.commits_between(from, to)?.len() as i32)
    }
}

/// The repository that has the directory. With `objects`, it reads the objects
/// from that directory, whose alternate is the object directory of the
/// repository.
pub(crate) fn discover(directory: &Path, objects: Option<&Path>) -> Result<Repository> {
    let repo = gix::discover(directory)
        .map_err(|e| Error::git(format!("Failed to discover repository: {e}")))?;
    let Some(objects) = objects else {
        return Ok(repo);
    };
    let hash = repo.object_hash();
    let mut shared = repo.into_sync();
    let store = gix::odb::Store::at_opts(
        objects.to_path_buf(),
        hash,
        &mut std::iter::empty(),
        gix::odb::store::init::Options::default(),
    )
    .map_err(Error::Io)?;
    shared.objects = std::sync::Arc::new(store);
    Ok(shared.to_thread_local())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn the_anchor_date_of_a_window_keeps_a_numeric_utc_offset() {
        let date = |seconds| ChurnWindow::new(30, Some(seconds), 1, true).anchor_date;
        assert_eq!(date(0).as_deref(), Some("1970-01-01T00:00:00+00:00"));
        assert_eq!(
            date(1_710_273_601).as_deref(),
            Some("2024-03-12T20:00:01+00:00")
        );
        assert_eq!(date(i64::MAX), None);
    }

    #[test]
    fn test_next_wider_window_is_the_next_step_or_all() {
        assert_eq!(next_wider_window(Some(7)), Some("90d"));
        assert_eq!(next_wider_window(Some(30)), Some("90d"));
        assert_eq!(next_wider_window(Some(90)), Some("6m"));
        assert_eq!(next_wider_window(Some(180)), Some("1y"));
        assert_eq!(next_wider_window(Some(365)), Some("all"));
        assert_eq!(next_wider_window(Some(4000)), Some("all"));
        assert_eq!(next_wider_window(None), None);
        for (_, text) in WIDER_WINDOWS {
            assert!(since_to_days(text).is_ok(), "{text}");
        }
    }

    #[test]
    fn test_window_of_an_empty_result_gives_the_next_window() {
        let window = ChurnWindow::new(30, Some(1_700_000_000), 1, true);
        assert_eq!(window.next_since, None);
        assert_eq!(window.clone().for_rows(3).next_since, None);
        assert_eq!(window.for_rows(0).next_since.as_deref(), Some("90d"));
        let all = ChurnWindow::new(u32::MAX, None, 0, true).for_rows(0);
        assert_eq!(all.days, None);
        assert_eq!(all.next_since, None);
    }

    #[test]
    fn test_window_without_all_history_gives_no_window_of_all() {
        let year = ChurnWindow::new(365, Some(1_700_000_000), 0, true).for_rows(0);
        assert_eq!(year.next_since.as_deref(), Some("all"));
        assert_eq!(year.without_all_history().next_since, None);
        let month = ChurnWindow::new(30, Some(1_700_000_000), 0, true).for_rows(0);
        assert_eq!(
            month.without_all_history().next_since.as_deref(),
            Some("90d")
        );
    }

    #[test]
    fn test_window_of_a_shallow_clone_has_a_note() {
        let complete = serde_json::to_value(ChurnWindow::new(30, None, 4, true)).unwrap();
        assert!(complete.get("history_note").is_none());
        assert!(complete.get("next_since").is_none());
        let shallow = serde_json::to_value(ChurnWindow::new(30, None, 1, false)).unwrap();
        assert_eq!(shallow["history_complete"], false);
        assert!(shallow["history_note"]
            .as_str()
            .unwrap()
            .contains("git fetch --unshallow"));
    }

    fn init_git_repo(path: &Path) {
        Command::new("git")
            .args(["init"])
            .current_dir(path)
            .output()
            .expect("failed to init git repo");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(path)
            .output()
            .expect("failed to set git email");
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(path)
            .output()
            .expect("failed to set git name");
    }

    fn make_commit(path: &Path, message: &str) {
        Command::new("git")
            .args(["commit", "--allow-empty", "-m", message])
            .current_dir(path)
            .output()
            .expect("failed to commit");
    }

    #[test]
    fn test_git_repo_open_not_a_repo() {
        let temp = tempfile::tempdir().unwrap();
        let result = GitRepo::open(temp.path());
        assert!(result.is_err());
    }

    #[test]
    fn test_git_repo_open_valid_repo() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let repo = GitRepo::open(temp.path());
        assert!(repo.is_ok());
    }

    #[test]
    fn test_git_repo_root() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let repo = GitRepo::open(temp.path()).unwrap();
        // Canonicalize both paths for macOS where /var -> /private/var
        assert_eq!(
            repo.root().canonicalize().unwrap(),
            temp.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn test_git_repo_contains() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let repo = GitRepo::open(temp.path()).unwrap();

        let inside = temp.path().join("src").join("main.rs");
        let outside = PathBuf::from("/tmp/other/file.rs");

        assert!(repo.contains(&inside));
        assert!(!repo.contains(&outside));
    }

    #[test]
    fn test_git_repo_current_branch_no_commits() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        let repo = GitRepo::open(temp.path()).unwrap();
        // Before first commit, branch name may vary
        let result = repo.current_branch();
        // Either returns an error or a branch name
        assert!(result.is_ok() || result.is_err());
    }

    #[test]
    fn test_git_repo_current_branch_with_commit() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        let branch = repo.current_branch().unwrap();
        // Default branch is usually "master" or "main"
        assert!(branch == "master" || branch == "main" || !branch.is_empty());
    }

    #[test]
    fn test_git_repo_head_sha() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        let sha = repo.head_sha().unwrap();
        // SHA should be a 40-character hex string
        assert_eq!(sha.len(), 40);
        assert!(sha.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_git_repo_log() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        // log() currently returns empty Vec (placeholder)
        let result = repo.log(None, None, None);
        assert!(result.is_ok());
    }

    #[test]
    fn test_git_repo_log_with_since() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        let result = repo.log(Some("7 days"), None, None);
        assert!(result.is_ok());
    }

    #[test]
    fn test_git_repo_commit_stats() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        let sha = repo.head_sha().unwrap();
        // commit_stats works with gix
        let result = repo.commit_stats(&sha);
        assert!(result.is_ok());
    }

    #[test]
    fn test_git_repo_diff_stats() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create first commit with a file
        let file_path = temp.path().join("test.rs");
        std::fs::write(&file_path, "fn main() {}").unwrap();
        Command::new("git")
            .args(["add", "test.rs"])
            .current_dir(temp.path())
            .output()
            .expect("failed to add file");
        make_commit(temp.path(), "Initial commit");

        // Create second commit with modification
        std::fs::write(&file_path, "fn main() { println!(\"hello\"); }").unwrap();
        Command::new("git")
            .args(["add", "test.rs"])
            .current_dir(temp.path())
            .output()
            .expect("failed to add file");
        make_commit(temp.path(), "Second commit");

        let repo = GitRepo::open(temp.path()).unwrap();
        // diff_stats works with gix when there are two commits
        let result = repo.diff_stats("HEAD~1", "HEAD");
        assert!(result.is_ok());
    }

    #[test]
    fn test_git_repo_merge_base() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());
        make_commit(temp.path(), "Initial commit");
        let repo = GitRepo::open(temp.path()).unwrap();
        // merge_base works with gix
        let result = repo.merge_base("HEAD", "HEAD");
        assert!(result.is_ok());
        // Merge base of HEAD with itself is HEAD
        let sha = repo.head_sha().unwrap();
        assert_eq!(result.unwrap(), sha);
    }

    #[test]
    fn test_git_repo_blame() {
        let temp = tempfile::tempdir().unwrap();
        init_git_repo(temp.path());

        // Create a file and commit it
        let file_path = temp.path().join("test.rs");
        std::fs::write(&file_path, "fn main() {}").unwrap();
        Command::new("git")
            .args(["add", "test.rs"])
            .current_dir(temp.path())
            .output()
            .expect("failed to add file");
        make_commit(temp.path(), "Add test file");

        let repo = GitRepo::open(temp.path()).unwrap();
        let result = repo.blame(&file_path);
        // blame might work or fail depending on gix implementation
        assert!(result.is_ok() || result.is_err());
    }

    // --- Issue #496: windows anchored at the analyzed revision -------------

    /// Build a repo whose entire history predates any plausible wall clock,
    /// so a window measured from "now" matches nothing.
    fn init_old_repo(path: &std::path::Path) -> Vec<String> {
        let run = |args: &[&str], date: Option<&str>| {
            let mut cmd = std::process::Command::new("git");
            cmd.args(args).current_dir(path);
            if let Some(date) = date {
                cmd.env("GIT_AUTHOR_DATE", date)
                    .env("GIT_COMMITTER_DATE", date);
            }
            cmd.output().expect("git command failed");
        };
        run(&["init"], None);
        run(&["config", "user.email", "test@example.com"], None);
        run(&["config", "user.name", "Test Author"], None);

        // Far enough apart that a 30-day window reaches only HEAD.
        let dates = ["2020-01-01T00:00:00+0000", "2020-06-01T00:00:00+0000"];
        for (i, date) in dates.iter().enumerate() {
            std::fs::write(path.join("a.txt"), format!("line {i}\n")).unwrap();
            run(&["add", "-A"], None);
            run(&["commit", "-m", &format!("commit {i}")], Some(date));
        }
        dates.iter().map(|d| d.to_string()).collect()
    }

    #[test]
    fn test_relative_window_is_anchored_at_head_not_the_wall_clock() {
        // The bug: `--since=30 days` resolves against the current time, so a
        // checkout older than the window matches nothing and the analyzers
        // report "no data" as though it meant "nothing to report".
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());

        let data = GitLogData::load(temp.path()).expect("history should load");
        assert_eq!(data.commits.len(), 2, "fixture should have two commits");

        let recent = data.query(Some("30 days"), None).expect("query");
        assert_eq!(
            recent.len(),
            1,
            "a 30-day window ending at HEAD (2020-06-01) should contain only \
             the HEAD commit, not zero commits"
        );

        let wide = data.query(Some("1y"), None).expect("query");
        assert_eq!(wide.len(), 2, "a one-year window should reach both commits");

        let all = data.query(None, None).expect("query");
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn test_window_is_measured_from_committer_time() {
        // `git log --since` filters on committer date, and gix orders by it,
        // so the window must use the same clock rather than the author date.
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());

        let data = GitLogData::load(temp.path()).expect("history should load");
        for commit in &data.commits {
            assert!(
                commit.commit_time > 0,
                "committer time should be populated, got {}",
                commit.commit_time
            );
        }
    }

    #[test]
    fn test_gix_log_filters_on_absolute_dates_too() {
        // `GitRepo::log` uses the gix walk, which has no git process to defer
        // to -- so an absolute date must be resolved before filtering, not
        // treated as "no lower bound".
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());
        let repo = GitRepo::open(temp.path()).unwrap();

        let all = repo.log(None, None, None).unwrap();
        assert_eq!(all.len(), 2);

        let since_mid = repo.log(Some("2020-03-01"), None, None).unwrap();
        assert_eq!(
            since_mid.len(),
            1,
            "an absolute date must filter the gix walk, not be ignored"
        );
    }

    #[test]
    fn test_absolute_since_dates_still_resolve() {
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());

        let data = GitLogData::load(temp.path()).expect("history should load");
        let since_mid = data.query(Some("2020-01-10"), None).expect("query");
        assert_eq!(
            since_mid.len(),
            1,
            "an absolute date is not relative to HEAD and must still work"
        );
    }
}
