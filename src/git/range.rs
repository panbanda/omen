//! The two sides of a comparison: the merge base with a target, and the head,
//! which is `HEAD` or the working tree.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{FileChange, GitRepo};
use crate::core::{Error, Result, TreeSource};

/// The merge base with a target and a head.
///
/// The head is the commit `HEAD`, or the working tree. For the working tree,
/// git writes the tree that `git add` and `git commit` give for the directory
/// at this moment. The tree is in a temporary directory, thus nothing changes
/// in the repository, and an edit during the analysis has no effect.
pub struct Range {
    directory: PathBuf,
    /// The name that the user gave, or the default branch.
    pub target: String,
    /// The full hash of the merge base.
    pub base: String,
    /// The full hash of `HEAD`.
    pub head: String,
    snapshot: Option<Snapshot>,
}

/// The working tree as a git tree, with the objects that the repository does
/// not have.
struct Snapshot {
    directory: tempfile::TempDir,
    tree: String,
}

impl Snapshot {
    fn objects(&self) -> PathBuf {
        self.directory.path().join("objects")
    }

    /// The tree of the directory with the staged changes, the changes without
    /// a stage, and the files that git does not track and does not ignore. The
    /// rest of the repository is as in the index.
    fn of(directory: &Path) -> Result<Self> {
        let repo = super::discover(directory, None)?;
        let temporary = tempfile::tempdir().map_err(Error::Io)?;
        let objects = temporary.path().join("objects");
        std::fs::create_dir_all(objects.join("info")).map_err(Error::Io)?;
        let shared = repo.common_dir().join("objects").canonicalize()?;
        let mut alternates = path_bytes(&shared);
        alternates.push(b'\n');
        std::fs::write(objects.join("info").join("alternates"), alternates)?;
        let index = temporary.path().join("index");
        match std::fs::copy(repo.index_path(), &index) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::Io(error)),
        }

        let git = |arguments: &[&str]| -> Result<String> {
            let output = Command::new("git")
                .arg("-C")
                .arg(directory)
                .args([
                    "-c",
                    "core.splitIndex=false",
                    "-c",
                    "core.safecrlf=false",
                    "-c",
                    "core.looseCompression=0",
                    "-c",
                    "advice.addEmbeddedRepo=false",
                ])
                .args(arguments)
                .env("GIT_INDEX_FILE", &index)
                .env("GIT_OBJECT_DIRECTORY", &objects)
                .output()
                .map_err(Error::Io)?;
            if !output.status.success() {
                return Err(Error::git(format!(
                    "Git cannot read the working tree: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        };
        git(&["add", "--all", "--", "."])?;
        let tree = git(&["write-tree"])?;
        Ok(Self {
            directory: temporary,
            tree,
        })
    }
}

impl Range {
    /// The range from the merge base of `target` and `HEAD` to `HEAD`, or to
    /// the working tree. Without a target, the target is the default branch.
    pub fn new(directory: &Path, target: Option<&str>, worktree: bool) -> Result<Self> {
        let repo = GitRepo::open(directory)?;
        let target = match target {
            Some(target) => target.to_string(),
            None => repo.default_branch()?,
        };
        Ok(Self {
            base: repo.merge_base(&target, "HEAD")?,
            head: repo.head_sha()?,
            snapshot: worktree.then(|| Snapshot::of(directory)).transpose()?,
            directory: directory.to_path_buf(),
            target,
        })
    }

    /// The directory whose files the range compares.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The head is the working tree.
    pub fn is_worktree(&self) -> bool {
        self.snapshot.is_some()
    }

    /// The head is the working tree, and it differs from `HEAD`.
    pub fn has_uncommitted_changes(&self) -> Result<bool> {
        if self.snapshot.is_none() {
            return Ok(false);
        }
        let head = TreeSource::new_or_empty(&self.directory, &self.head)?;
        Ok(head.tree_id() != self.head_source()?.tree_id())
    }

    /// The commit or the tree that has the files of the head.
    fn head_tree(&self) -> &str {
        self.snapshot
            .as_ref()
            .map_or(&self.head, |snapshot| &snapshot.tree)
    }

    fn objects(&self) -> Option<PathBuf> {
        self.snapshot.as_ref().map(Snapshot::objects)
    }

    /// The files of the directory at the merge base.
    pub fn base_source(&self) -> Result<TreeSource> {
        TreeSource::new_or_empty(&self.directory, &self.base)
    }

    /// The files of the directory at the head.
    pub fn head_source(&self) -> Result<TreeSource> {
        TreeSource::in_objects(&self.directory, self.head_tree(), self.objects().as_deref())
    }

    /// The changed files of the directory with their numbers of lines.
    pub fn file_changes(&self) -> Result<Vec<FileChange>> {
        GitRepo::open_with_objects(&self.directory, self.objects().as_deref())?
            .diff_stats(&self.base, self.head_tree())
    }

    /// The output of `git diff` from the merge base to the head. The paths are
    /// from the directory.
    pub fn git_diff(&self, options: &[&str]) -> Result<Vec<u8>> {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.directory)
            .args(["diff", "--relative", "-M"])
            .args(options)
            .args([&self.base, self.head_tree()]);
        if let Some(objects) = self.objects() {
            command.env("GIT_OBJECT_DIRECTORY", objects);
        }
        let output = command.output().map_err(Error::Io)?;
        if !output.status.success() {
            return Err(Error::git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(output.stdout)
    }
}

fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().into_owned().into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ContentSource;
    use crate::git::test_repo::TestRepo;

    fn text(source: &TreeSource, file: &str) -> Option<String> {
        let content = source.read(Path::new(file)).ok()?;
        Some(String::from_utf8(content).unwrap())
    }

    fn changes(range: &Range) -> Vec<(String, u32, u32)> {
        let mut changes: Vec<(String, u32, u32)> = range
            .file_changes()
            .unwrap()
            .iter()
            .map(|change| {
                let file = change.path.to_string_lossy().into_owned();
                (file, change.additions, change.deletions)
            })
            .collect();
        changes.sort();
        changes
    }

    #[test]
    fn test_the_working_tree_has_each_edit_and_the_repository_does_not_change() {
        let repo = TestRepo::new();
        repo.write(".gitignore", "ignored.py\n")
            .write("staged.py", "a = 1\n")
            .write("edited.py", "a = 1\n")
            .write("removed.py", "a = 1\n")
            .write("same.py", "a = 1\n")
            .commit("base");
        repo.write("staged.py", "a = 2\n");
        repo.git(&["add", "staged.py"]);
        repo.write("edited.py", "a = 1\nb = 2\n")
            .write("ignored.py", "a = 1\n")
            .write("new.py", "new = 5\n");
        std::fs::remove_file(repo.path().join("removed.py")).unwrap();
        let state = || {
            let status = repo.git(&["status", "--porcelain"]);
            (status, repo.git(&["count-objects"]))
        };
        let before = state();

        let commit = Range::new(repo.path(), Some("main"), false).unwrap();
        assert!(changes(&commit).is_empty());
        assert_eq!(
            text(&commit.head_source().unwrap(), "staged.py").as_deref(),
            Some("a = 1\n")
        );

        let range = Range::new(repo.path(), Some("main"), true).unwrap();
        let expected = [
            ("edited.py", 1, 0),
            ("new.py", 1, 0),
            ("removed.py", 0, 1),
            ("staged.py", 1, 1),
        ];
        assert_eq!(
            changes(&range),
            expected.map(|(file, added, deleted)| (file.to_string(), added, deleted))
        );
        let head = range.head_source().unwrap();
        assert_eq!(text(&head, "new.py").as_deref(), Some("new = 5\n"));
        assert_eq!(text(&head, "same.py").as_deref(), Some("a = 1\n"));
        assert_eq!(text(&head, "ignored.py"), None);
        assert_eq!(text(&head, "removed.py"), None);
        // An edit after this moment has no effect.
        repo.write("new.py", "changed\n");
        assert_eq!(text(&head, "new.py").as_deref(), Some("new = 5\n"));
        repo.write("new.py", "new = 5\n");
        assert_eq!(state(), before);
    }

    #[test]
    fn test_a_file_with_a_new_name_is_a_rename_before_git_tracks_it() {
        let repo = TestRepo::new();
        let lines = crate::git::test_repo::lines(20);
        repo.write("sub/old.py", &lines)
            .write("top.py", "a = 1\n")
            .commit("base");
        std::fs::rename(
            repo.path().join("sub/old.py"),
            repo.path().join("sub/new.py"),
        )
        .unwrap();
        repo.write("top.py", "a = 2\n");
        let range = Range::new(&repo.path().join("sub"), None, true).unwrap();
        assert_eq!(range.target, "main");
        assert_eq!(
            range.git_diff(&["--name-status", "-z"]).unwrap(),
            b"R100\0old.py\0new.py\0"
        );
        assert_eq!(changes(&range), [("new.py".to_string(), 0, 0)]);
        assert!(text(&range.head_source().unwrap(), "new.py").is_some());
    }

    #[test]
    fn test_the_end_of_line_filter_of_git_applies_to_the_working_tree() {
        let repo = TestRepo::new();
        repo.git(&["config", "core.autocrlf", "true"]);
        repo.write("a.py", "a = 1\nb = 2\n").commit("base");
        repo.write("a.py", "a = 1\r\nb = 3\r\n");
        let range = Range::new(repo.path(), Some("main"), true).unwrap();
        assert_eq!(
            text(&range.head_source().unwrap(), "a.py").as_deref(),
            Some("a = 1\nb = 3\n")
        );
    }
}
