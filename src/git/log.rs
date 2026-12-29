//! Git log operations.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use gix::Repository;
use serde::{Deserialize, Serialize};

use crate::core::{Error, Result};

/// A git commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Commit {
    /// Commit SHA.
    pub sha: String,
    /// Author name.
    pub author: String,
    /// Author email.
    pub email: String,
    /// Author timestamp, for attribution and display.
    pub timestamp: i64,
    /// Committer timestamp.
    ///
    /// This is the clock `git log --since` filters on and gix's
    /// `ByCommitTime` orders by, so every time window must use it. The author
    /// date can be moved arbitrarily far out of topological order by a
    /// rebase.
    #[serde(default)]
    pub commit_time: i64,
    /// Commit message (first line).
    pub message: String,
    /// Files changed in this commit.
    pub files: Vec<FileChange>,
}

/// A file change in a commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    /// File path.
    pub path: PathBuf,
    /// Lines added.
    pub additions: u32,
    /// Lines deleted.
    pub deletions: u32,
    /// Change type (added, modified, deleted, renamed).
    pub change_type: ChangeType,
}

/// Type of file change.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// Statistics for a single commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitStats {
    /// Commit SHA.
    pub sha: String,
    /// Total lines added.
    pub additions: u32,
    /// Total lines deleted.
    pub deletions: u32,
    /// Number of files changed.
    pub files_changed: usize,
}

/// Get commit log from repository.
///
/// This is a fast gix-based implementation that avoids spawning git CLI.
/// If `paths` is provided, only commits that touch those paths are returned.
pub fn get_log(
    repo: &Repository,
    since: Option<&str>,
    paths: Option<&[PathBuf]>,
    limit: Option<usize>,
) -> Result<Vec<Commit>> {
    let head = repo
        .head_id()
        .map_err(|e| Error::git(format!("Failed to get HEAD: {e}")))?;

    let cutoff_time = match since {
        Some(since) => resolve_cutoff(repo, since)?,
        None => None,
    };

    let walk = repo
        .rev_walk([head])
        .sorting(gix::revision::walk::Sorting::ByCommitTime(
            gix::traverse::commit::simple::CommitTimeOrder::NewestFirst,
        ))
        .all()
        .map_err(|e| Error::git(format!("Failed to walk commits: {e}")))?;

    let mut commits = Vec::new();

    for info in walk {
        let info = info.map_err(|e| Error::git(format!("Failed to read commit: {e}")))?;
        let commit = info
            .object()
            .map_err(|e| Error::git(format!("Failed to get commit object: {e}")))?;

        let author = commit.author().map_err(|e| Error::git(format!("{e}")))?;
        let timestamp = author.seconds();
        let commit_time = commit
            .committer()
            .map(|committer| committer.seconds())
            .unwrap_or(timestamp);

        // Skip commits older than the cutoff. The walk is ordered by
        // committer time, so the filter must use the same clock.
        if let Some(cutoff) = cutoff_time {
            if commit_time < cutoff {
                break;
            }
        }

        if let Some(filter_paths) = paths {
            if !changes_any_path(repo, &commit, filter_paths)? {
                continue;
            }
        }

        let message = commit
            .message()
            .map_err(|e| Error::git(format!("{e}")))?
            .title
            .to_string();

        commits.push(Commit {
            sha: commit.id.to_string(),
            author: author.name.to_string(),
            email: author.email.to_string(),
            timestamp,
            commit_time,
            message,
            files: Vec::new(), // File changes calculated separately if needed
        });

        if let Some(max) = limit {
            if commits.len() >= max {
                break;
            }
        }
    }

    if let Some(max) = limit {
        commits.truncate(max);
    }

    Ok(commits)
}

/// The committer time of the repository's HEAD commit, or `None` when HEAD is
/// unborn and there is therefore no history to window.
///
/// Only an unborn HEAD yields `None`. Every other failure propagates: a
/// corrupt ref silently becoming "no history" is exactly the kind of quiet
/// degradation this whole change is meant to remove.
pub fn head_commit_time(repo: &Repository) -> Result<Option<i64>> {
    let mut head = repo
        .head()
        .map_err(|e| Error::git(format!("Failed to read HEAD: {e}")))?;
    if head.is_unborn() {
        return Ok(None);
    }
    let commit = head
        .peel_to_commit()
        .map_err(|e| Error::git(format!("Failed to peel HEAD to a commit: {e}")))?;
    let committer = commit
        .committer()
        .map_err(|e| Error::git(format!("Failed to read HEAD committer: {e}")))?;
    Ok(Some(committer.seconds()))
}

/// How a `since` string resolved against the analyzed revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cutoff {
    /// No lower bound: all of history.
    All,
    /// A relative window, anchored at the revision, ending at this timestamp.
    At(i64),
    /// Not a relative duration; git must resolve it (an absolute date).
    Unresolved,
}

/// Resolve a relative `since` window against the analyzed revision's own date.
///
/// Anchoring at HEAD rather than at the wall clock is what makes a window
/// meaningful in a worktree, at a release tag, mid-bisect, or in a repository
/// that simply has not been committed to lately. It also makes the result
/// deterministic: the same revision analyzed on two different days scores the
/// same.
pub fn anchored_cutoff(repo: &Repository, since: &str) -> Result<Cutoff> {
    if is_since_all(since) {
        return Ok(Cutoff::All);
    }
    let Some(duration) = parse_since_duration(since) else {
        return Ok(Cutoff::Unresolved);
    };
    let Some(anchor) = head_commit_time(repo)? else {
        return Ok(Cutoff::All);
    };
    Ok(cutoff_from(anchor, duration))
}

/// Resolve any `since` string to a concrete cutoff, asking git to parse the
/// absolute dates this module's own duration parser does not understand.
///
/// The gix walks need this: they have no git process to defer to, so without
/// it an absolute date would silently mean "no lower bound".
pub fn resolve_cutoff(repo: &Repository, since: &str) -> Result<Option<i64>> {
    match anchored_cutoff(repo, since)? {
        Cutoff::At(cutoff) => Ok(Some(cutoff)),
        Cutoff::All => Ok(None),
        Cutoff::Unresolved => {
            let Some(workdir) = repo.workdir() else {
                return Ok(None);
            };
            Ok(git_resolved_since(workdir, since).ok())
        }
    }
}

/// Ask `git rev-parse` to turn a date expression into a timestamp.
pub fn git_resolved_since(repo_path: &std::path::Path, since: &str) -> Result<i64> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", &format!("--since={since}")])
        .current_dir(repo_path)
        .output()
        .map_err(|error| Error::git(format!("Failed to resolve git date: {error}")))?;
    if !output.status.success() {
        return Err(Error::git(format!(
            "Failed to resolve git date: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let value = String::from_utf8_lossy(&output.stdout);
    value
        .trim()
        .strip_prefix("--max-age=")
        .and_then(|timestamp| timestamp.parse().ok())
        .ok_or_else(|| Error::git(format!("Invalid git date result: {value}")))
}

/// Turn an anchor and a window width into a cutoff.
///
/// A window wide enough to reach past the epoch is all of history. It must not
/// become a negative timestamp: git's approxidate reads `--since=@-3710...`
/// as roughly *now* and returns an empty log -- the exact silent-empty failure
/// this change exists to fix. The all-history sentinel (`u32::MAX` days)
/// always lands here.
pub fn cutoff_from(anchor: i64, duration: std::time::Duration) -> Cutoff {
    match i64::try_from(duration.as_secs())
        .ok()
        .and_then(|seconds| anchor.checked_sub(seconds))
    {
        Some(cutoff) if cutoff > 0 => Cutoff::At(cutoff),
        _ => Cutoff::All,
    }
}

/// Returns true if the since string means "all history" (no time limit).
pub fn is_since_all(since: &str) -> bool {
    matches!(since.trim().to_lowercase().as_str(), "all" | "forever")
}

/// Parse "since" duration strings like "30 days ago", "1 week", "6m", "1y" to days.
///
/// Returns the number of days, or None if the format is invalid.
/// Returns None for "all" (meaning no time limit).
pub fn parse_since_to_days(since: &str) -> Option<u32> {
    if is_since_all(since) {
        return None;
    }
    parse_since_duration(since).map(|d| u32::try_from(d.as_secs() / 86400).unwrap_or(u32::MAX))
}

/// Gives the number of days of a time window such as `30d`, `6m`, `1y`, or
/// `all`. `u32::MAX` is the value for all the history.
///
/// [`parse_since_to_days`] gives `None` for `all` and also for text that is
/// not a window. A caller that reads `None` as all the history thus accepts
/// each spelling error. This function gives an error for such text.
pub fn since_to_days(since: &str) -> std::result::Result<u32, String> {
    if is_since_all(since) {
        return Ok(u32::MAX);
    }
    match parse_since_to_days(since) {
        Some(days) if days > 0 => Ok(days),
        _ => Err(format!(
            "{since:?} is not a time window. Use a duration such as 30d, 3m, or 1y, or use \"all\"."
        )),
    }
}

/// Parse "since" duration strings like "30 days ago", "1 week", "6m", "1y".
pub fn parse_since_duration(since: &str) -> Option<std::time::Duration> {
    let since = since.trim().to_lowercase();

    // Handle "X days ago" format
    if since.ends_with(" ago") {
        let without_ago = &since[..since.len() - 4];
        return parse_since_duration(without_ago);
    }

    // Find where the number ends and the unit begins
    let first_alpha = since
        .find(|c: char| c.is_alphabetic())
        .unwrap_or(since.len());
    let num_str = &since[..first_alpha];
    let unit = since[first_alpha..].trim();

    let num: u64 = num_str.trim().parse().ok()?;

    let seconds_per_unit = match unit {
        "d" | "day" | "days" => 86400,
        "w" | "wk" | "wks" | "week" | "weeks" => 604800,
        "m" | "mo" | "mon" | "month" | "months" => 2592000, // 30 days
        "y" | "yr" | "yrs" | "year" | "years" => 31536000,  // 365 days
        _ => return None,
    };

    Some(std::time::Duration::from_secs(
        num.saturating_mul(seconds_per_unit),
    ))
}

/// Tells if a commit changes one of the paths, which are files or directories.
///
/// The object of a path tells its content, thus the function reads no diff. A
/// merge changes a path when the path is different from each parent.
fn changes_any_path(
    repo: &Repository,
    commit: &gix::Commit<'_>,
    paths: &[PathBuf],
) -> Result<bool> {
    let error = |e: &dyn std::fmt::Display| Error::git(format!("Failed to read commit tree: {e}"));
    let object_at = |tree: &gix::Tree<'_>, path: &Path| {
        tree.lookup_entry_by_path(path)
            .map(|entry| entry.map(|entry| (entry.mode(), entry.object_id())))
            .map_err(|e| error(&e))
    };
    let tree = commit.tree().map_err(|e| error(&e))?;
    let mut parents = Vec::new();
    for parent in commit.parent_ids() {
        // A shallow clone does not have the parent of its oldest commit.
        let parent = repo
            .try_find_object(parent.detach())
            .map_err(|e| error(&e))?;
        if let Some(parent) = parent {
            parents.push(parent.peel_to_tree().map_err(|e| error(&e))?);
        }
    }
    for path in paths {
        let here = object_at(&tree, path)?;
        if parents.is_empty() {
            if here.is_some() {
                return Ok(true);
            }
            continue;
        }
        let mut differs = true;
        for parent in &parents {
            differs &= object_at(parent, path)? != here;
        }
        if differs {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The header of a commit. It starts with the byte 1, and each of its fields
/// ends with a NUL byte. `%aN` and `%aE` are the author by the mailmap, as
/// `git blame` gives it.
const LOG_FORMAT: &str = "--format=%x01%H%x00%aN%x00%aE%x00%at%x00%ct%x00%s";

/// A `git log` with the options that [`parse_log`] needs. They replace the
/// configuration of the user, thus the output has one form.
fn git_log(workdir: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(workdir).args([
        "--literal-pathspecs",
        "-c",
        "log.showRoot=true",
        "log",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-show-signature",
        "--encoding=UTF-8",
        LOG_FORMAT,
    ]);
    command
}

/// The options that find renames.
const FIND_RENAMES: [&str; 2] = ["-M", "-l1000"];

fn log_output(mut command: Command) -> Result<Vec<LogCommit>> {
    let output = command
        .output()
        .map_err(|e| Error::git(format!("Failed to run git log: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::git(format!("git log failed: {stderr}")));
    }
    parse_log(&output.stdout)
}

/// One commit of `git log`, with the paths that the files had at that commit.
#[derive(Debug)]
struct LogCommit {
    commit: Commit,
    changes: Vec<LogChange>,
}

#[derive(Debug)]
struct LogChange {
    change_type: ChangeType,
    path: PathBuf,
    /// The path before the commit, for a rename.
    old_path: Option<PathBuf>,
    /// The added and the deleted lines. A binary file has none.
    lines: Option<(u32, u32)>,
}

/// Reads the output of [`git_log`], with or without `--numstat`.
fn parse_log(output: &[u8]) -> Result<Vec<LogCommit>> {
    let mut fields = Fields { rest: output };
    let mut commits = Vec::new();
    while !fields.rest.is_empty() {
        let sha = fields.text()?;
        let sha = sha
            .strip_prefix('\u{1}')
            .ok_or_else(|| Error::git("Unexpected output of git log: no commit header"))?
            .to_string();
        let author = fields.text()?;
        let email = fields.text()?;
        let timestamp = fields.text()?;
        let commit_time = fields.text()?;
        let message = fields.text()?;
        let timestamp = timestamp.parse().unwrap_or(0);
        let commit = Commit {
            sha,
            author,
            email,
            timestamp,
            commit_time: commit_time.parse().unwrap_or(timestamp),
            message,
            files: Vec::new(),
        };
        fields.skip(b'\n');
        let mut changes = fields.raw_changes()?;
        fields.line_counts(&mut changes)?;
        commits.push(LogCommit { commit, changes });
    }
    Ok(commits)
}

/// The fields of the output of git. Each field ends with a NUL byte.
struct Fields<'a> {
    rest: &'a [u8],
}

impl<'a> Fields<'a> {
    fn next(&mut self) -> Result<&'a [u8]> {
        let end = self
            .rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| Error::git("Unexpected end of the output of git log"))?;
        let field = &self.rest[..end];
        self.rest = &self.rest[end + 1..];
        Ok(field)
    }

    fn text(&mut self) -> Result<String> {
        Ok(String::from_utf8_lossy(self.next()?).into_owned())
    }

    fn path(&mut self) -> Result<PathBuf> {
        path_of(self.next()?)
    }

    fn skip(&mut self, byte: u8) {
        if self.rest.first() == Some(&byte) {
            self.rest = &self.rest[1..];
        }
    }

    /// The entries of `--raw`: `:<modes> <objects> <status>`, and then the
    /// path. A rename has the old path and the new path.
    fn raw_changes(&mut self) -> Result<Vec<LogChange>> {
        let mut changes = Vec::new();
        while self.rest.first() == Some(&b':') {
            let entry = self.text()?;
            let status = entry.rsplit(' ').next().unwrap_or_default();
            let first = self.path()?;
            let (change_type, path, old_path) = match status.chars().next() {
                Some('A') => (ChangeType::Added, first, None),
                Some('D') => (ChangeType::Deleted, first, None),
                Some('R') => (ChangeType::Renamed, self.path()?, Some(first)),
                _ => (ChangeType::Modified, first, None),
            };
            changes.push(LogChange {
                change_type,
                path,
                old_path,
                lines: None,
            });
        }
        Ok(changes)
    }

    /// The entries of `--numstat`: `<added>\t<deleted>\t<path>`. A rename has
    /// an empty path, and then the old path and the new path. The entries
    /// have the sequence of the entries of `--raw`.
    fn line_counts(&mut self, changes: &mut [LogChange]) -> Result<()> {
        let mut position = 0;
        while self
            .rest
            .first()
            .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'-')
        {
            let entry = self.next()?;
            let mut parts = entry.splitn(3, |byte| *byte == b'\t');
            let (Some(added), Some(deleted), Some(path)) =
                (parts.next(), parts.next(), parts.next())
            else {
                return Err(Error::git("Unexpected output of git log: no line counts"));
            };
            let path = if path.is_empty() {
                self.next()?;
                self.path()?
            } else {
                path_of(path)?
            };
            let number = |text: &[u8]| std::str::from_utf8(text).ok()?.parse::<u32>().ok();
            let found = changes[position..]
                .iter()
                .position(|change| change.path == path)
                .ok_or_else(|| Error::git("Unexpected output of git log: an unknown path"))?;
            position += found + 1;
            changes[position - 1].lines = number(added).zip(number(deleted));
        }
        Ok(())
    }
}

fn path_of(bytes: &[u8]) -> Result<PathBuf> {
    gix::path::from_byte_slice(bytes)
        .map(Path::to_path_buf)
        .map_err(|_| Error::git("A path of the repository is not valid on this system"))
}

/// Gives each change the path that the file has at the newest commit.
///
/// The commits are in sequence from the newest to the oldest. A rename gives
/// each older change of the old path to the new path. A commit that adds the
/// old path is the start of that file, thus a still older file at the same
/// path is a different file and keeps its path.
fn use_current_paths(commits: &mut [LogCommit]) {
    let mut current: HashMap<PathBuf, PathBuf> = HashMap::new();
    for commit in commits {
        let mut renames = Vec::new();
        let mut starts = Vec::new();
        for change in &mut commit.changes {
            let path = current
                .get(&change.path)
                .unwrap_or(&change.path)
                .to_path_buf();
            let at_commit = std::mem::replace(&mut change.path, path);
            match change.old_path.take() {
                Some(old) => {
                    renames.push((old, change.path.clone()));
                    starts.push(at_commit);
                }
                None if change.change_type == ChangeType::Added => starts.push(at_commit),
                None => {}
            }
        }
        for path in starts {
            current.remove(&path);
        }
        for (old, path) in renames {
            if old != path {
                current.insert(old, path);
            }
        }
    }
}

/// The changed files of one commit below the directory `prefix`, with the paths
/// from that directory. The value is `None` when the commit changes no file
/// there. A binary file has no lines, thus it is not in the list.
fn files_below(changes: &[LogChange], prefix: &Path) -> Option<Vec<FileChange>> {
    let mut touched = prefix.as_os_str().is_empty();
    let mut files: Vec<FileChange> = Vec::with_capacity(changes.len());
    // The place of each file. One commit can change each file of a repository,
    // thus a search in `files` for each change is too slow.
    let mut places: HashMap<&Path, usize> = HashMap::with_capacity(changes.len());
    for change in changes {
        let Ok(path) = change.path.strip_prefix(prefix) else {
            continue;
        };
        touched = true;
        let Some((additions, deletions)) = change.lines else {
            continue;
        };
        // A branch can change two files that are one file at `HEAD`.
        match places.entry(path) {
            Entry::Occupied(place) => {
                let file = &mut files[*place.get()];
                file.additions += additions;
                file.deletions += deletions;
            }
            Entry::Vacant(place) => {
                place.insert(files.len());
                files.push(FileChange {
                    path: path.to_path_buf(),
                    additions,
                    deletions,
                    change_type: change.change_type,
                });
            }
        }
    }
    touched.then_some(files)
}

/// Get commit log with file change statistics (numstat equivalent).
///
/// The path of a change is the path that the file has at `HEAD`, thus the
/// history of a file includes its history before a rename. `prefix` is a
/// directory of the repository. The result then has only the commits that
/// change a file below it, and the paths are relative to it.
///
/// Uses git CLI for performance - gix tree diff is ~160x slower.
pub fn get_log_with_stats(
    repo: &Repository,
    prefix: &Path,
    since: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<Commit>> {
    let repo_path = repo
        .workdir()
        .ok_or_else(|| Error::git("Not a work tree"))?;

    let mut cmd = git_log(repo_path);
    cmd.arg("--numstat").args(FIND_RENAMES);

    if let Some(since_str) = since {
        // A relative window is measured from the analyzed revision, not from
        // the wall clock, so an old checkout still sees its own history.
        match anchored_cutoff(repo, since_str)? {
            Cutoff::At(cutoff) => {
                cmd.arg(format!("--since=@{cutoff}"));
            }
            Cutoff::Unresolved => {
                cmd.arg(format!("--since={since_str}"));
            }
            // No lower bound at all: asking git for one would only risk
            // resolving it back to the present.
            Cutoff::All => {}
        }
    }

    let whole_repository = prefix.as_os_str().is_empty();
    if let Some(max) = limit.filter(|_| whole_repository) {
        cmd.arg(format!("-n{max}"));
    }

    let mut log = log_output(cmd)?;
    use_current_paths(&mut log);
    let commits = log.into_iter().filter_map(|entry| {
        Some(Commit {
            files: files_below(&entry.changes, prefix)?,
            ..entry.commit
        })
    });
    Ok(match limit {
        Some(max) => commits.take(max).collect(),
        None => commits.collect(),
    })
}

/// Per-file churn entry: the commits that changed the file.
#[derive(Debug, Clone, Default)]
pub struct FileChurnEntry {
    /// The author of each commit, by its hash.
    pub commits: BTreeMap<String, String>,
}

impl FileChurnEntry {
    pub fn commit_count(&self) -> i32 {
        self.commits.len() as i32
    }

    /// The authors, in the sequence of their names.
    pub fn authors(&self) -> BTreeSet<&str> {
        self.commits.values().map(String::as_str).collect()
    }
}

/// Get per-file churn (commit count + authors) for a specific set of paths,
/// which are relative to the directory `prefix` of the repository. The churn
/// of a file includes its history before a rename.
///
/// Git itself filters the commits by path, avoiding the cost of scanning the
/// entire history. Such a log shows a rename as a new file and a deleted
/// file. For each commit that adds or deletes a file, the function thus asks
/// git for the whole commit. It continues with the old path before that commit.
pub fn get_file_churn(
    repo: &Repository,
    prefix: &Path,
    paths: &[String],
) -> Result<HashMap<String, FileChurnEntry>> {
    let repo_path = repo
        .workdir()
        .ok_or_else(|| Error::git("Not a work tree"))?;

    // The file of `paths` that has the commits of each path, and the commit
    // whose parent is the start of the log. The first log starts at `HEAD`.
    let mut searches: BTreeMap<Option<String>, HashMap<PathBuf, &str>> = BTreeMap::new();
    if !paths.is_empty() {
        let files = paths.iter().map(|path| (prefix.join(path), path.as_str()));
        searches.insert(None, files.collect());
    }
    let mut churn: HashMap<String, FileChurnEntry> = HashMap::new();

    while let Some((before, files)) = searches.pop_first() {
        let mut cmd = git_log(repo_path);
        cmd.arg("--no-renames");
        cmd.arg(match &before {
            Some(sha) => format!("{sha}^"),
            None => "HEAD".to_string(),
        });
        cmd.arg("--");
        let mut arguments: Vec<&OsStr> = files.keys().map(|path| path.as_os_str()).collect();
        arguments.sort();
        cmd.args(arguments);

        let log = log_output(cmd)?;
        let renames = renames_of(repo_path, &log, &files)?;
        // The paths whose older commits are the history of a different file.
        let mut different: HashSet<PathBuf> = HashSet::new();
        for LogCommit { commit, changes } in log {
            for change in changes {
                let Some(file) = files.get(&change.path) else {
                    continue;
                };
                let key = (commit.sha.clone(), change.path);
                let is_start = change.change_type == ChangeType::Added;
                if different.contains(&key.1) {
                    // Before its start, the path has the file of the search
                    // again. An old path has only one file.
                    if is_start && before.is_none() {
                        different.remove(&key.1);
                    }
                    continue;
                }
                if renames.from.contains(&key) {
                    different.insert(key.1);
                    continue;
                }
                if is_start {
                    if let Some(old_path) = renames.to.get(&key) {
                        searches
                            .entry(Some(commit.sha.clone()))
                            .or_default()
                            .insert(old_path.clone(), file);
                    }
                    if before.is_some() {
                        different.insert(key.1);
                    }
                }
                churn
                    .entry(file.to_string())
                    .or_default()
                    .commits
                    .insert(key.0, commit.author.clone());
            }
        }
    }

    Ok(churn)
}

/// The renames of some commits. A key is a commit and a path.
#[derive(Default)]
struct Renames {
    /// The old path of each new path.
    to: HashMap<(String, PathBuf), PathBuf>,
    /// The old paths.
    from: HashSet<(String, PathBuf)>,
}

/// The renames of the commits of a log without renames that add or delete one
/// of the files. Git finds a rename only in the whole commit.
fn renames_of(
    repo_path: &Path,
    log: &[LogCommit],
    files: &HashMap<PathBuf, &str>,
) -> Result<Renames> {
    let commits: Vec<&str> = log
        .iter()
        .filter(|entry| {
            entry.changes.iter().any(|change| {
                matches!(change.change_type, ChangeType::Added | ChangeType::Deleted)
                    && files.contains_key(&change.path)
            })
        })
        .map(|entry| entry.commit.sha.as_str())
        .collect();
    let mut renames = Renames::default();
    // The length of a command line has a limit.
    for commits in commits.chunks(500) {
        let mut cmd = git_log(repo_path);
        cmd.arg("--no-walk").args(FIND_RENAMES).args(commits);
        for LogCommit { commit, changes } in log_output(cmd)? {
            for change in changes {
                if let Some(old_path) = change.old_path {
                    renames.from.insert((commit.sha.clone(), old_path.clone()));
                    renames
                        .to
                        .insert((commit.sha.clone(), change.path), old_path);
                }
            }
        }
    }
    Ok(renames)
}

/// Get commit log with file change statistics using gix (slower but pure Rust).
///
/// Note: This is ~160x slower than CLI for large repos. Use get_log_with_stats() for performance.
#[allow(dead_code)]
pub fn get_log_with_stats_gix(
    repo: &Repository,
    since: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<Commit>> {
    let head = repo
        .head_id()
        .map_err(|e| Error::git(format!("Failed to get HEAD: {e}")))?;

    let cutoff_time = match since {
        Some(since) => resolve_cutoff(repo, since)?,
        None => None,
    };

    let walk = repo
        .rev_walk([head])
        .sorting(gix::revision::walk::Sorting::ByCommitTime(
            gix::traverse::commit::simple::CommitTimeOrder::NewestFirst,
        ))
        .all()
        .map_err(|e| Error::git(format!("Failed to walk commits: {e}")))?;

    let mut commits = Vec::new();

    for info in walk {
        let info = info.map_err(|e| Error::git(format!("Failed to read commit: {e}")))?;
        let commit = info
            .object()
            .map_err(|e| Error::git(format!("Failed to get commit object: {e}")))?;

        let author = commit.author().map_err(|e| Error::git(format!("{e}")))?;
        let timestamp = author.seconds();
        let commit_time = commit
            .committer()
            .map(|committer| committer.seconds())
            .unwrap_or(timestamp);

        // Skip commits older than the cutoff. The walk is ordered by
        // committer time, so the filter must use the same clock.
        if let Some(cutoff) = cutoff_time {
            if commit_time < cutoff {
                break;
            }
        }

        let message = commit
            .message()
            .map_err(|e| Error::git(format!("{e}")))?
            .title
            .to_string();

        // Get file changes by diffing against parent
        let files = get_commit_file_changes(repo, &commit)?;

        commits.push(Commit {
            sha: commit.id.to_string(),
            author: author.name.to_string(),
            email: author.email.to_string(),
            timestamp,
            commit_time,
            message,
            files,
        });

        if let Some(max) = limit {
            if commits.len() >= max {
                break;
            }
        }
    }

    if let Some(max) = limit {
        commits.truncate(max);
    }

    Ok(commits)
}

/// Get file changes for a single commit by diffing against its first parent.
fn get_commit_file_changes(repo: &Repository, commit: &gix::Commit<'_>) -> Result<Vec<FileChange>> {
    let tree = commit
        .tree()
        .map_err(|e| Error::git(format!("Failed to get commit tree: {e}")))?;

    // Get parent tree (or empty tree for root commit)
    let parent_tree = commit
        .parent_ids()
        .next()
        .and_then(|parent_id| repo.find_commit(parent_id).ok().and_then(|c| c.tree().ok()));

    let mut changes = Vec::new();

    if let Some(parent) = parent_tree {
        let mut resource_cache = repo
            .diff_resource_cache_for_tree_diff()
            .map_err(|e| Error::git(format!("{e}")))?;

        parent
            .changes()
            .map_err(|e| Error::git(format!("{e}")))?
            .options(|opts| {
                opts.track_path();
                opts.track_rewrites(Some(gix::diff::Rewrites::default()));
            })
            .for_each_to_obtain_tree_with_cache(&tree, &mut resource_cache, |change| {
                use gix::object::tree::diff::Change;
                let (path, change_type, is_blob) = match change {
                    Change::Addition {
                        location,
                        entry_mode,
                        ..
                    } => (
                        PathBuf::from(location.to_string()),
                        ChangeType::Added,
                        entry_mode.is_blob(),
                    ),
                    Change::Deletion {
                        location,
                        entry_mode,
                        ..
                    } => (
                        PathBuf::from(location.to_string()),
                        ChangeType::Deleted,
                        entry_mode.is_blob(),
                    ),
                    Change::Modification {
                        location,
                        entry_mode,
                        ..
                    } => (
                        PathBuf::from(location.to_string()),
                        ChangeType::Modified,
                        entry_mode.is_blob(),
                    ),
                    Change::Rewrite {
                        location,
                        entry_mode,
                        ..
                    } => (
                        PathBuf::from(location.to_string()),
                        ChangeType::Renamed,
                        entry_mode.is_blob(),
                    ),
                };
                // Only include blob (file) entries, not tree (directory) entries
                if is_blob {
                    changes.push(FileChange {
                        path,
                        additions: 0,
                        deletions: 0,
                        change_type,
                    });
                }
                Ok(std::ops::ControlFlow::Continue(()))
            })
            .map_err(|e| Error::git(format!("{e}")))?;
    } else {
        // Root commit - all files are additions
        let mut recorder = gix::traverse::tree::Recorder::default();
        tree.traverse()
            .breadthfirst(&mut recorder)
            .map_err(|e| Error::git(format!("{e}")))?;

        for entry in recorder.records {
            if entry.mode.is_blob() {
                changes.push(FileChange {
                    path: PathBuf::from(entry.filepath.to_string()),
                    additions: 0,
                    deletions: 0,
                    change_type: ChangeType::Added,
                });
            }
        }
    }

    Ok(changes)
}

/// Get statistics for a specific commit.
pub fn get_commit_stats(repo: &Repository, sha: &str) -> Result<CommitStats> {
    let oid = gix::ObjectId::from_hex(sha.as_bytes())
        .map_err(|e| Error::git(format!("Invalid SHA: {e}")))?;

    let commit = repo
        .find_commit(oid)
        .map_err(|e| Error::git(format!("Commit not found: {e}")))?;

    let files = get_commit_file_changes(repo, &commit)?;

    let additions: u32 = files.iter().map(|f| f.additions).sum();
    let deletions: u32 = files.iter().map(|f| f.deletions).sum();

    Ok(CommitStats {
        sha: sha.to_string(),
        additions,
        deletions,
        files_changed: files.len(),
    })
}

/// The tree of the directory `prefix` in a commit, or `None` when the commit
/// does not have the directory.
pub(crate) fn directory_tree<'repo>(
    repo: &'repo Repository,
    reference: &str,
    prefix: &Path,
) -> Result<Option<gix::Tree<'repo>>> {
    let tree = repo
        .rev_parse_single(reference.as_bytes())
        .map_err(|e| Error::git(format!("Invalid ref '{reference}': {e}")))?
        .object()
        .map_err(|e| Error::git(format!("{e}")))?
        .peel_to_commit()
        .map_err(|e| Error::git(format!("{e}")))?
        .tree()
        .map_err(|e| Error::git(format!("{e}")))?;
    if prefix.as_os_str().is_empty() {
        return Ok(Some(tree));
    }
    let entry = tree
        .lookup_entry_by_path(prefix)
        .map_err(|e| Error::git(format!("{e}")))?
        .filter(|entry| entry.mode().is_tree());
    let Some(entry) = entry else {
        return Ok(None);
    };
    entry
        .object()
        .map_err(|e| Error::git(format!("{e}")))?
        .try_into_tree()
        .map(Some)
        .map_err(|e| Error::git(format!("{e}")))
}

/// Get diff stats between two refs, for the files of the directory `prefix`.
/// The paths are relative to that directory.
pub fn get_diff_stats(
    repo: &Repository,
    prefix: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<FileChange>> {
    let tree_of = |reference| {
        let tree = directory_tree(repo, reference, prefix)?;
        Ok::<_, Error>(tree.unwrap_or_else(|| repo.empty_tree()))
    };
    let from_tree = tree_of(from)?;
    let to_tree = tree_of(to)?;

    let mut changes = Vec::new();
    let mut resource_cache = repo
        .diff_resource_cache_for_tree_diff()
        .map_err(|e| Error::git(format!("{e}")))?;

    from_tree
        .changes()
        .map_err(|e| Error::git(format!("{e}")))?
        .options(|opts| {
            opts.track_path();
            opts.track_rewrites(Some(gix::diff::Rewrites::default()));
        })
        .for_each_to_obtain_tree(&to_tree, |change| {
            use gix::object::tree::diff::Change;
            let (path, change_type, is_blob) = match &change {
                Change::Addition {
                    location,
                    entry_mode,
                    ..
                } => (
                    PathBuf::from(location.to_string()),
                    ChangeType::Added,
                    entry_mode.is_blob(),
                ),
                Change::Deletion {
                    location,
                    entry_mode,
                    ..
                } => (
                    PathBuf::from(location.to_string()),
                    ChangeType::Deleted,
                    entry_mode.is_blob(),
                ),
                Change::Modification {
                    location,
                    entry_mode,
                    ..
                } => (
                    PathBuf::from(location.to_string()),
                    ChangeType::Modified,
                    entry_mode.is_blob(),
                ),
                Change::Rewrite {
                    location,
                    entry_mode,
                    ..
                } => (
                    PathBuf::from(location.to_string()),
                    ChangeType::Renamed,
                    entry_mode.is_blob(),
                ),
            };
            if is_blob {
                let (additions, deletions) = change
                    .diff(&mut resource_cache)
                    .ok()
                    .and_then(|mut platform| platform.line_counts().ok())
                    .flatten()
                    .map(|counts| (counts.insertions, counts.removals))
                    .unwrap_or((0, 0));
                resource_cache.clear_resource_cache_keep_allocation();
                changes.push(FileChange {
                    path,
                    additions,
                    deletions,
                    change_type,
                });
            }
            Ok(std::ops::ControlFlow::Continue(()))
        })
        .map_err(|e| Error::git(format!("{e}")))?;

    Ok(changes)
}

/// Get merge base between two refs.
pub fn get_merge_base(repo: &Repository, ref1: &str, ref2: &str) -> Result<String> {
    let id1 = repo
        .rev_parse_single(ref1.as_bytes())
        .map_err(|e| Error::git(format!("Invalid ref '{}': {}", ref1, e)))?;

    let id2 = repo
        .rev_parse_single(ref2.as_bytes())
        .map_err(|e| Error::git(format!("Invalid ref '{}': {}", ref2, e)))?;

    let base = repo
        .merge_base(id1, id2)
        .map_err(|e| Error::git(format!("Failed to find merge base: {e}")))?
        .ok_or_else(|| {
            Error::git(format!(
                "Failed to find merge base: '{ref1}' and '{ref2}' have no common commit"
            ))
        })?;

    Ok(base.to_string())
}

/// The hashes of the commits that `to` has and `from` does not have
/// (equivalent to git rev-list from..to). With a directory, the result has
/// only the commits that change it.
pub fn get_commits_between(
    repo: &Repository,
    prefix: &Path,
    from: &str,
    to: &str,
) -> Result<Vec<String>> {
    let resolve = |reference: &str| {
        repo.rev_parse_single(reference.as_bytes())
            .map_err(|e| Error::git(format!("Invalid ref '{reference}': {e}")))
    };
    let walk = repo
        .rev_walk([resolve(to)?])
        .with_hidden([resolve(from)?])
        .all()
        .map_err(|e| Error::git(format!("Failed to walk commits: {e}")))?;

    let directory = [prefix.to_path_buf()];
    let mut commits = Vec::new();
    for info in walk {
        let info = info.map_err(|e| Error::git(format!("Failed to read commit: {e}")))?;
        if !prefix.as_os_str().is_empty() {
            let commit = info
                .object()
                .map_err(|e| Error::git(format!("Failed to get commit object: {e}")))?;
            if !changes_any_path(repo, &commit, &directory)? {
                continue;
            }
        }
        commits.push(info.id.to_string());
    }

    Ok(commits)
}

/// The number of commits of each author in a revision or a range, for the
/// commits that change the directory `prefix`. The names come from the mailmap.
pub fn get_commits_by_author(
    repo: &Repository,
    prefix: &Path,
    range: &str,
) -> Result<HashMap<String, i32>> {
    let repo_path = repo
        .workdir()
        .ok_or_else(|| Error::git("Not a work tree"))?;
    let mut command = Command::new("git");
    command.current_dir(repo_path).args([
        "--literal-pathspecs",
        "shortlog",
        "--summary",
        "--end-of-options",
        range,
        "--",
    ]);
    if !prefix.as_os_str().is_empty() {
        command.arg(prefix);
    }
    let output = command
        .output()
        .map_err(|e| Error::git(format!("Failed to run git shortlog: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::git(format!("git shortlog failed: {stderr}")));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            let (count, author) = line
                .split_once('\t')
                .ok_or_else(|| Error::git("Unexpected output of git shortlog"))?;
            let count = count
                .trim()
                .parse()
                .map_err(|_| Error::git("Unexpected output of git shortlog"))?;
            Ok((author.to_string(), count))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(path: &str, lines: (u32, u32)) -> LogChange {
        LogChange {
            change_type: ChangeType::Modified,
            path: PathBuf::from(path),
            old_path: None,
            lines: Some(lines),
        }
    }

    #[test]
    fn two_paths_of_a_commit_that_are_one_file_give_one_row_at_the_first_place() {
        let changes = [
            change("pkg/b.rs", (1, 2)),
            change("pkg/a.rs", (3, 4)),
            change("root.rs", (9, 9)),
            change("pkg/b.rs", (10, 20)),
            change("pkg/c.rs", (5, 6)),
        ];
        let rows = |prefix: &str| -> Vec<(String, u32, u32)> {
            files_below(&changes, Path::new(prefix))
                .unwrap()
                .into_iter()
                .map(|file| {
                    let path = file.path.to_string_lossy().into_owned();
                    (path, file.additions, file.deletions)
                })
                .collect()
        };
        let row = |path: &str, added, deleted| (path.to_string(), added, deleted);
        assert_eq!(
            rows("pkg"),
            [row("b.rs", 11, 22), row("a.rs", 3, 4), row("c.rs", 5, 6)]
        );
        assert_eq!(rows("").len(), 4);
        assert!(files_below(&changes, Path::new("other")).is_none());
        assert_eq!(files_below(&[], Path::new("")).unwrap().len(), 0);
    }

    /// The first commit of a repository, a vendored directory, or a formatter
    /// can change each file of a repository.
    #[test]
    fn the_files_of_a_commit_are_read_in_linear_time() {
        use crate::index::timing::{assert_scales_linearly, Stopwatch};

        assert_scales_linearly("the files of one commit", 10_000, |size| {
            let changes: Vec<LogChange> = (0..size)
                .map(|file| change(&format!("src/m{}/file_{file}.rs", file / 200), (1, 0)))
                .collect();
            let started = Stopwatch::start();
            let files = files_below(&changes, Path::new("src")).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(files.len(), size);
            elapsed
        });
    }

    #[test]
    fn test_commit_struct() {
        let commit = Commit {
            sha: "abc123".to_string(),
            author: "Test Author".to_string(),
            email: "test@example.com".to_string(),
            timestamp: 1704067200,
            commit_time: 1704067200,
            message: "Initial commit".to_string(),
            files: vec![],
        };
        assert_eq!(commit.sha, "abc123");
        assert_eq!(commit.author, "Test Author");
        assert_eq!(commit.email, "test@example.com");
        assert_eq!(commit.timestamp, 1704067200);
        assert_eq!(commit.message, "Initial commit");
        assert!(commit.files.is_empty());
    }

    #[test]
    fn test_file_change_struct() {
        let change = FileChange {
            path: PathBuf::from("src/main.rs"),
            additions: 10,
            deletions: 5,
            change_type: ChangeType::Modified,
        };
        assert_eq!(change.path, PathBuf::from("src/main.rs"));
        assert_eq!(change.additions, 10);
        assert_eq!(change.deletions, 5);
        assert_eq!(change.change_type, ChangeType::Modified);
    }

    #[test]
    fn test_change_type_variants() {
        assert_eq!(ChangeType::Added, ChangeType::Added);
        assert_eq!(ChangeType::Modified, ChangeType::Modified);
        assert_eq!(ChangeType::Deleted, ChangeType::Deleted);
        assert_eq!(ChangeType::Renamed, ChangeType::Renamed);
    }

    #[test]
    fn test_commit_stats_struct() {
        let stats = CommitStats {
            sha: "abc123".to_string(),
            additions: 100,
            deletions: 50,
            files_changed: 5,
        };
        assert_eq!(stats.sha, "abc123");
        assert_eq!(stats.additions, 100);
        assert_eq!(stats.deletions, 50);
        assert_eq!(stats.files_changed, 5);
    }

    #[test]
    fn test_commit_serialization() {
        let commit = Commit {
            sha: "abc123".to_string(),
            author: "Test Author".to_string(),
            email: "test@example.com".to_string(),
            timestamp: 1704067200,
            commit_time: 1704067200,
            message: "Test commit".to_string(),
            files: vec![],
        };
        let json = serde_json::to_string(&commit).unwrap();
        assert!(json.contains("\"sha\":\"abc123\""));
        assert!(json.contains("\"author\":\"Test Author\""));
    }

    #[test]
    fn test_file_change_serialization() {
        let change = FileChange {
            path: PathBuf::from("test.rs"),
            additions: 10,
            deletions: 5,
            change_type: ChangeType::Added,
        };
        let json = serde_json::to_string(&change).unwrap();
        assert!(json.contains("\"additions\":10"));
        assert!(json.contains("\"deletions\":5"));
        assert!(json.contains("\"change_type\":\"added\""));
    }

    #[test]
    fn test_commit_stats_serialization() {
        let stats = CommitStats {
            sha: "abc123".to_string(),
            additions: 100,
            deletions: 50,
            files_changed: 5,
        };
        let json = serde_json::to_string(&stats).unwrap();
        assert!(json.contains("\"additions\":100"));
        assert!(json.contains("\"deletions\":50"));
        assert!(json.contains("\"files_changed\":5"));
    }

    #[test]
    fn test_commit_with_files() {
        let commit = Commit {
            sha: "abc123".to_string(),
            author: "Test Author".to_string(),
            email: "test@example.com".to_string(),
            timestamp: 1704067200,
            commit_time: 1704067200,
            message: "Test commit".to_string(),
            files: vec![
                FileChange {
                    path: PathBuf::from("file1.rs"),
                    additions: 10,
                    deletions: 5,
                    change_type: ChangeType::Modified,
                },
                FileChange {
                    path: PathBuf::from("file2.rs"),
                    additions: 20,
                    deletions: 0,
                    change_type: ChangeType::Added,
                },
            ],
        };
        assert_eq!(commit.files.len(), 2);
        assert_eq!(commit.files[0].path, PathBuf::from("file1.rs"));
        assert_eq!(commit.files[1].path, PathBuf::from("file2.rs"));
    }

    #[test]
    fn test_change_type_serialization() {
        assert_eq!(
            serde_json::to_string(&ChangeType::Added).unwrap(),
            "\"added\""
        );
        assert_eq!(
            serde_json::to_string(&ChangeType::Modified).unwrap(),
            "\"modified\""
        );
        assert_eq!(
            serde_json::to_string(&ChangeType::Deleted).unwrap(),
            "\"deleted\""
        );
        assert_eq!(
            serde_json::to_string(&ChangeType::Renamed).unwrap(),
            "\"renamed\""
        );
    }

    #[test]
    fn test_change_type_deserialization() {
        assert_eq!(
            serde_json::from_str::<ChangeType>("\"added\"").unwrap(),
            ChangeType::Added
        );
        assert_eq!(
            serde_json::from_str::<ChangeType>("\"modified\"").unwrap(),
            ChangeType::Modified
        );
        assert_eq!(
            serde_json::from_str::<ChangeType>("\"deleted\"").unwrap(),
            ChangeType::Deleted
        );
        assert_eq!(
            serde_json::from_str::<ChangeType>("\"renamed\"").unwrap(),
            ChangeType::Renamed
        );
    }

    #[test]
    fn test_get_log_filters_by_path() {
        use std::process::Command;

        // Create a temp directory for the test repo
        let temp = tempfile::tempdir().unwrap();
        let repo_path = temp.path();

        // Initialize git repo
        Command::new("git")
            .args(["init"])
            .current_dir(repo_path)
            .output()
            .expect("failed to init git repo");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git email");
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git name");

        // Create file1.rs and commit it
        std::fs::write(repo_path.join("file1.rs"), "fn file1() {}").unwrap();
        Command::new("git")
            .args(["add", "file1.rs"])
            .current_dir(repo_path)
            .output()
            .expect("failed to add file1");
        Command::new("git")
            .args(["commit", "-m", "Add file1"])
            .current_dir(repo_path)
            .output()
            .expect("failed to commit file1");

        // Create file2.rs and commit it
        std::fs::write(repo_path.join("file2.rs"), "fn file2() {}").unwrap();
        Command::new("git")
            .args(["add", "file2.rs"])
            .current_dir(repo_path)
            .output()
            .expect("failed to add file2");
        Command::new("git")
            .args(["commit", "-m", "Add file2"])
            .current_dir(repo_path)
            .output()
            .expect("failed to commit file2");

        // Modify file1.rs and commit it
        std::fs::write(
            repo_path.join("file1.rs"),
            "fn file1() { println!(\"modified\"); }",
        )
        .unwrap();
        Command::new("git")
            .args(["add", "file1.rs"])
            .current_dir(repo_path)
            .output()
            .expect("failed to add modified file1");
        Command::new("git")
            .args(["commit", "-m", "Modify file1"])
            .current_dir(repo_path)
            .output()
            .expect("failed to commit modified file1");

        // Open the repo with gix
        let repo = gix::open(repo_path).expect("failed to open repo");

        // Get log for file1.rs only - should return 2 commits (Add file1, Modify file1)
        let file1_path = PathBuf::from("file1.rs");
        let paths = [file1_path];
        let commits = get_log(&repo, None, Some(&paths), None).expect("failed to get log");

        // After fix: Should return only 2 commits that touch file1.rs
        assert_eq!(
            commits.len(),
            2,
            "Expected 2 commits touching file1.rs, got {} commits: {:?}",
            commits.len(),
            commits.iter().map(|c| &c.message).collect::<Vec<_>>()
        );

        // Verify the commits are the right ones (trim whitespace from messages)
        let messages: Vec<_> = commits.iter().map(|c| c.message.trim()).collect();
        assert!(
            messages.iter().any(|m| m.contains("Modify file1")),
            "Should contain 'Modify file1' commit, got: {:?}",
            messages
        );
        assert!(
            messages.iter().any(|m| m.contains("Add file1")),
            "Should contain 'Add file1' commit, got: {:?}",
            messages
        );
        assert!(
            !messages.iter().any(|m| m.contains("Add file2")),
            "Should NOT contain 'Add file2' commit, got: {:?}",
            messages
        );
    }

    #[test]
    fn test_wide_windows_become_all_history_not_a_negative_cutoff() {
        use std::time::Duration;
        let anchor = 1_700_000_000;

        assert_eq!(
            cutoff_from(anchor, Duration::from_secs(30 * 86_400)),
            Cutoff::At(anchor - 30 * 86_400)
        );

        // The all-history sentinel: `u32::MAX days` reaches far past the
        // epoch. It must not become `--since=@-371...`, which git's
        // approxidate reads as roughly *now* and answers with an empty log --
        // the silent-empty failure this change exists to remove.
        let sentinel = parse_since_duration(&format!("{} days", u32::MAX)).unwrap();
        assert_eq!(cutoff_from(anchor, sentinel), Cutoff::All);

        // So does any window wider than the anchor itself.
        assert_eq!(
            cutoff_from(anchor, Duration::from_secs(anchor as u64 + 1)),
            Cutoff::All
        );
    }

    #[test]
    fn test_parse_since_to_days() {
        // Test years
        assert_eq!(parse_since_to_days("1y"), Some(365));
        assert_eq!(parse_since_to_days("10y"), Some(3650));
        assert_eq!(parse_since_to_days("1 year"), Some(365));
        assert_eq!(parse_since_to_days("2 years"), Some(730));

        // Test months
        assert_eq!(parse_since_to_days("6m"), Some(180));
        assert_eq!(parse_since_to_days("6mo"), Some(180));
        assert_eq!(parse_since_to_days("1 month"), Some(30));
        assert_eq!(parse_since_to_days("3 months"), Some(90));

        // Test weeks
        assert_eq!(parse_since_to_days("1w"), Some(7));
        assert_eq!(parse_since_to_days("2 weeks"), Some(14));

        // Test days
        assert_eq!(parse_since_to_days("30 days"), Some(30));
        assert_eq!(parse_since_to_days("90d"), Some(90));

        // Test "all" returns None (no time limit)
        assert_eq!(parse_since_to_days("all"), None);
        assert_eq!(parse_since_to_days("ALL"), None);
        assert_eq!(parse_since_to_days("forever"), None);

        // Test invalid
        assert_eq!(parse_since_to_days("invalid"), None);
        assert_eq!(parse_since_to_days(""), None);
    }

    #[test]
    fn since_to_days_gives_the_days_of_a_duration_and_the_maximum_for_all() {
        assert_eq!(since_to_days("30d"), Ok(30));
        assert_eq!(since_to_days("6m"), Ok(180));
        assert_eq!(since_to_days("1y"), Ok(365));
        assert_eq!(since_to_days("all"), Ok(u32::MAX));
        assert_eq!(since_to_days(" Forever "), Ok(u32::MAX));
    }

    #[test]
    fn since_to_days_rejects_text_that_is_not_a_window() {
        let invalid = ["nonsense", "", "6", "m", "-3d", "0d", "2024-01-01"];
        let accepted: Vec<&str> = invalid
            .into_iter()
            .filter(|text| since_to_days(text).is_ok())
            .collect();
        assert_eq!(accepted, Vec::<&str>::new());
    }

    #[test]
    fn a_window_too_large_for_the_integers_is_all_the_history() {
        for since in [
            "18446744073709551615d",
            "18446744073709551615y",
            "4294967295y",
        ] {
            assert_eq!(since_to_days(since), Ok(u32::MAX), "{since}");
        }
        assert_eq!(
            cutoff_from(1_000, std::time::Duration::from_secs(u64::MAX)),
            Cutoff::All
        );
    }

    #[test]
    fn since_to_days_error_names_the_value() {
        let error = since_to_days("nonsense").expect_err("not a window");
        assert!(error.contains("\"nonsense\""), "{error}");
    }

    #[test]
    fn test_is_since_all() {
        assert!(is_since_all("all"));
        assert!(is_since_all("ALL"));
        assert!(is_since_all("All"));
        assert!(is_since_all("forever"));
        assert!(is_since_all("  all  "));
        assert!(!is_since_all("1y"));
        assert!(!is_since_all(""));
        assert!(!is_since_all("6m"));
    }

    #[test]
    fn test_get_log_with_stats_passes_limit_flag() {
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let repo_path = temp.path();

        // Initialize git repo with multiple commits
        Command::new("git")
            .args(["init"])
            .current_dir(repo_path)
            .output()
            .expect("failed to init git repo");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git email");
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git name");

        for i in 0..5 {
            let filename = format!("file{}.rs", i);
            std::fs::write(repo_path.join(&filename), format!("fn f{}() {{}}", i)).unwrap();
            Command::new("git")
                .args(["add", &filename])
                .current_dir(repo_path)
                .output()
                .expect("failed to add file");
            Command::new("git")
                .args(["commit", "-m", &format!("Add file{}", i)])
                .current_dir(repo_path)
                .output()
                .expect("failed to commit");
        }

        let repo = gix::open(repo_path).expect("failed to open repo");

        // Without limit: all 5 commits
        let all = get_log_with_stats(&repo, Path::new(""), None, None).expect("failed to get log");
        assert_eq!(all.len(), 5);

        // With limit of 2: only 2 commits
        let limited = get_log_with_stats(&repo, Path::new(""), None, Some(2))
            .expect("failed to get limited log");
        assert_eq!(
            limited.len(),
            2,
            "Expected 2 commits with limit=2, got {}",
            limited.len()
        );
    }

    #[test]
    fn test_get_log_respects_limit() {
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let repo_path = temp.path();

        Command::new("git")
            .args(["init"])
            .current_dir(repo_path)
            .output()
            .expect("failed to init git repo");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git email");
        Command::new("git")
            .args(["config", "user.name", "Test User"])
            .current_dir(repo_path)
            .output()
            .expect("failed to set git name");

        for i in 0..5 {
            let filename = format!("file{}.rs", i);
            std::fs::write(repo_path.join(&filename), format!("fn f{}() {{}}", i)).unwrap();
            Command::new("git")
                .args(["add", &filename])
                .current_dir(repo_path)
                .output()
                .expect("failed to add file");
            Command::new("git")
                .args(["commit", "-m", &format!("Add file{}", i)])
                .current_dir(repo_path)
                .output()
                .expect("failed to commit");
        }

        let repo = gix::open(repo_path).expect("failed to open repo");

        // Without limit: all 5 commits
        let all = get_log(&repo, None, None, None).expect("failed to get log");
        assert_eq!(all.len(), 5);

        // With limit of 3: only 3 commits
        let limited = get_log(&repo, None, None, Some(3)).expect("failed to get limited log");
        assert_eq!(
            limited.len(),
            3,
            "Expected 3 commits with limit=3, got {}",
            limited.len()
        );
    }

    use crate::git::test_repo::{lines, TestRepo};

    /// The changes of each commit, from the newest to the oldest, as
    /// `path +additions -deletions type`.
    fn changes_of(repo: &TestRepo) -> Vec<Vec<String>> {
        history(repo)
            .into_iter()
            .map(|commit| {
                commit
                    .files
                    .iter()
                    .map(|file| {
                        format!(
                            "{} +{} -{} {:?}",
                            file.path.display(),
                            file.additions,
                            file.deletions,
                            file.change_type
                        )
                    })
                    .collect()
            })
            .collect()
    }

    fn history(repo: &TestRepo) -> Vec<Commit> {
        let repo = gix::open(repo.path()).unwrap();
        get_log_with_stats(&repo, Path::new(""), None, None).unwrap()
    }

    fn churn_of(repo: &TestRepo, paths: &[&str]) -> Vec<(String, i32, Vec<String>)> {
        let repo = gix::open(repo.path()).unwrap();
        let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
        let mut rows: Vec<_> = get_file_churn(&repo, Path::new(""), &paths)
            .unwrap()
            .into_iter()
            .map(|(path, entry)| {
                let authors: Vec<String> = entry.authors().into_iter().map(String::from).collect();
                (path, entry.commit_count(), authors)
            })
            .collect();
        rows.sort();
        rows
    }

    /// `src/old.py` with three commits, then a rename to `src/new.py` with one
    /// new line, then one more commit.
    fn renamed_repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.write("src/old.py", &lines(10)).commit("one");
        repo.write("src/old.py", &lines(11)).commit("two");
        repo.write("src/old.py", &lines(12)).commit("three");
        repo.git(&["mv", "src/old.py", "src/new.py"]);
        repo.write("src/new.py", &lines(13)).commit("rename");
        repo.write("src/new.py", &lines(14)).commit("four");
        repo
    }

    #[test]
    fn the_history_before_a_rename_belongs_to_the_new_path() {
        let repo = renamed_repo();
        let expected = [
            vec!["src/new.py +1 -0 Modified"],
            vec!["src/new.py +1 -0 Renamed"],
            vec!["src/new.py +1 -0 Modified"],
            vec!["src/new.py +1 -0 Modified"],
            vec!["src/new.py +10 -0 Added"],
        ];
        assert_eq!(changes_of(&repo), expected);
        // The configuration of the user does not change the result.
        repo.git(&["config", "diff.renames", "false"]);
        repo.git(&["config", "log.showRoot", "false"]);
        assert_eq!(changes_of(&repo), expected);
        assert_eq!(
            churn_of(&repo, &["src/new.py"]),
            [("src/new.py".to_string(), 5, vec!["Alice".to_string()])]
        );
    }

    #[test]
    fn a_chain_of_renames_gives_the_last_path() {
        let repo = TestRepo::new();
        repo.write("a.py", &lines(10)).commit("one");
        repo.git(&["mv", "a.py", "b.py"]);
        repo.commit("a to b");
        repo.git(&["mv", "b.py", "c.py"]);
        repo.commit("b to c");
        assert_eq!(
            changes_of(&repo),
            [
                ["c.py +0 -0 Renamed"],
                ["c.py +0 -0 Renamed"],
                ["c.py +10 -0 Added"]
            ]
        );
        assert_eq!(churn_of(&repo, &["c.py"])[0].1, 3);
    }

    #[test]
    fn a_rename_that_is_taken_back_gives_the_first_path() {
        let repo = TestRepo::new();
        repo.write("a.py", &lines(10)).commit("one");
        repo.git(&["mv", "a.py", "b.py"]);
        repo.commit("a to b");
        repo.git(&["mv", "b.py", "a.py"]);
        repo.commit("b to a");
        let paths: Vec<PathBuf> = history(&repo)
            .into_iter()
            .flat_map(|commit| commit.files)
            .map(|file| file.path)
            .collect();
        assert_eq!(paths, vec![PathBuf::from("a.py"); 3]);
        assert_eq!(churn_of(&repo, &["a.py"])[0].1, 3);
    }

    #[test]
    fn a_new_file_at_an_old_path_keeps_its_own_history() {
        let repo = TestRepo::new();
        repo.write("a.py", "first = 1\nsecond = 2\n").commit("one");
        repo.git(&["rm", "-q", "a.py"]);
        repo.commit("remove the first a.py");
        repo.write("a.py", &lines(10)).commit("two");
        repo.git(&["mv", "a.py", "b.py"]);
        repo.commit("a to b");
        repo.write("a.py", "other = 1\n").commit("a different a.py");
        repo.write("a.py", "other = 2\n").commit("three");
        assert_eq!(
            changes_of(&repo),
            [
                ["a.py +1 -1 Modified"],
                ["a.py +1 -0 Added"],
                ["b.py +0 -0 Renamed"],
                ["b.py +10 -0 Added"],
                ["a.py +0 -2 Deleted"],
                ["a.py +2 -0 Added"],
            ]
        );
        assert_eq!(
            churn_of(&repo, &["a.py", "b.py"]),
            [
                ("a.py".to_string(), 4, vec!["Alice".to_string()]),
                ("b.py".to_string(), 2, vec!["Alice".to_string()]),
            ]
        );
    }

    #[test]
    fn a_separator_in_a_name_a_subject_or_a_path_is_text() {
        let repo = TestRepo::new();
        repo.author("Alice | ACME", "alice@example.com");
        repo.write("abcdefgh|x.py", "a = 1\n")
            .write("caf\u{e9}.py", "a = 1\n")
            .write("a\tb.py", "a = 1\n");
        repo.commit("one|two|three");
        let commits = history(&repo);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].author, "Alice | ACME");
        assert_eq!(commits[0].email, "alice@example.com");
        assert_eq!(commits[0].message, "one|two|three");
        assert_eq!(commits[0].timestamp, 1_704_153_600);
        assert_eq!(commits[0].commit_time, 1_704_153_600);
        let paths: Vec<&str> = commits[0]
            .files
            .iter()
            .map(|file| file.path.to_str().unwrap())
            .collect();
        assert_eq!(paths, ["a\tb.py", "abcdefgh|x.py", "caf\u{e9}.py"]);
        let churn = churn_of(&repo, &["a\tb.py", "abcdefgh|x.py", "caf\u{e9}.py"]);
        assert_eq!(churn.len(), 3);
        assert!(churn.iter().all(|row| row.2 == ["Alice | ACME"]));
    }

    /// Imported history can have a commit with a Latin-1 name.
    #[test]
    fn bytes_that_are_not_utf8_do_not_stop_the_history() {
        use std::io::Write;
        let repo = TestRepo::new();
        repo.write("a.py", "a = 1\n").commit("one");
        let mut object = repo.git(&["cat-file", "commit", "HEAD"]).into_bytes();
        let at = object
            .windows(6)
            .position(|window| window == b"author")
            .unwrap();
        object.splice(at + 7..at + 12, *b"Jos\xe9");
        object.push(b'\n');
        let mut child = std::process::Command::new("git")
            .args(["hash-object", "-t", "commit", "-w", "--stdin"])
            .current_dir(repo.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&object).unwrap();
        let output = child.wait_with_output().unwrap();
        let hash = String::from_utf8(output.stdout).unwrap();
        repo.git(&["reset", "-q", "--hard", hash.trim()]);
        repo.write("a.py", "a = 2\n").commit("two");

        let authors: Vec<String> = history(&repo).into_iter().map(|c| c.author).collect();
        assert_eq!(authors, ["Alice", "Jos\u{fffd}"]);
        assert_eq!(churn_of(&repo, &["a.py"])[0].1, 2);
    }

    #[test]
    fn the_mailmap_gives_the_name_of_an_author() {
        let repo = TestRepo::new();
        repo.write("a.py", "a = 1\n").commit("one");
        repo.author("alice-old", "old@example.com");
        repo.write("a.py", "a = 2\n").commit("two");
        repo.author("Alice", "alice@example.com");
        repo.write(".mailmap", "Alice <alice@example.com> <old@example.com>\n")
            .commit("mailmap");
        for commit in history(&repo) {
            assert_eq!(
                (commit.author.as_str(), commit.email.as_str()),
                ("Alice", "alice@example.com")
            );
        }
        assert_eq!(churn_of(&repo, &["a.py"])[0].2, ["Alice"]);
    }

    #[test]
    fn a_binary_file_has_no_row() {
        let repo = TestRepo::new();
        std::fs::write(repo.path().join("b.bin"), [0u8, 1, 2]).unwrap();
        repo.write("a.py", "a = 1\n").commit("one");
        assert_eq!(changes_of(&repo), [["a.py +1 -0 Added"]]);
    }
}
