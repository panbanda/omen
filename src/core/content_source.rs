//! Content source abstraction for reading file contents.
//!
//! This module provides a trait for abstracting how file contents are read,
//! allowing analysis to work with both filesystem files and git tree objects.

use std::path::{Path, PathBuf};

use super::Result;

/// Trait for reading file contents from different sources.
///
/// Implementations can read from:
/// - Filesystem (current working directory)
/// - Git tree objects (historical commits without checkout)
pub trait ContentSource: Send + Sync {
    /// Read the contents of a file at the given path.
    fn read(&self, path: &Path) -> Result<Vec<u8>>;

    /// The files of one directory, in path order, without the files of the
    /// directories in it. A directory that does not exist has no files.
    fn list_directory(&self, directory: &Path) -> Result<Vec<PathBuf>>;
}

/// Reads file contents from the filesystem.
pub struct FilesystemSource {
    root: PathBuf,
}

impl FilesystemSource {
    /// Create a new filesystem source rooted at the given path.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl ContentSource for FilesystemSource {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let full_path = self.root.join(path);
        std::fs::read(&full_path).map_err(super::Error::Io)
    }

    fn list_directory(&self, directory: &Path) -> Result<Vec<PathBuf>> {
        let Ok(entries) = std::fs::read_dir(self.root.join(directory)) else {
            return Ok(Vec::new());
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
            .map(|entry| directory.join(entry.file_name()))
            .collect();
        files.sort();
        Ok(files)
    }
}

/// Reads file contents from the git tree of one directory at a specific commit.
/// Each path is from that directory, as it is for `FilesystemSource`. Does not require filesystem checkout - reads directly from git's object store.
///
/// The repository object database is shared while each read uses a cheap
/// thread-local handle.
#[derive(Clone)]
pub struct TreeSource {
    repo_path: PathBuf,
    repo: gix::ThreadSafeRepository,
    // Raw OID bytes. Vec to support both SHA-1 (20 bytes) and SHA-256 (32 bytes).
    tree_id: Vec<u8>,
}

/// The path of `directory` from the root of the repository. It is empty for the
/// root and for a repository without a working tree.
fn directory_in_repository(repo: &gix::Repository, directory: &Path) -> Result<PathBuf> {
    let Some(root) = repo.workdir() else {
        return Ok(PathBuf::new());
    };
    let (root, directory) = (root.canonicalize()?, directory.canonicalize()?);
    Ok(directory
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        // The `.git` directory of a linked worktree is not in its working tree.
        .unwrap_or_default())
}

impl TreeSource {
    /// The tree of the directory `repo_path` at the specified commit. The
    /// directory is the root of a repository, or a directory in one.
    pub fn new(repo_path: impl AsRef<Path>, commit_sha: &str) -> Result<Self> {
        let repo_path = repo_path.as_ref();
        Self::find(repo_path, commit_sha)?.ok_or_else(|| {
            super::Error::git(format!(
                "The directory `{}` does not exist in {commit_sha}.",
                repo_path.display()
            ))
        })
    }

    /// Like `new`. The value is `None` if the commit does not have the directory.
    pub fn find(repo_path: &Path, commit_sha: &str) -> Result<Option<Self>> {
        let repo = gix::discover(repo_path)
            .map_err(|e| super::Error::git(format!("Failed to open repository: {e}")))?;
        let directory = directory_in_repository(&repo, repo_path)?;

        let tree_id = {
            let commit_id = repo
                .rev_parse_single(commit_sha.as_bytes())
                .map_err(|e| {
                    super::Error::git(format!("Failed to parse commit {commit_sha}: {e}"))
                })?
                .detach();

            let commit = repo
                .find_object(commit_id)
                .map_err(|e| super::Error::git(format!("Failed to find commit: {e}")))?
                .try_into_commit()
                .map_err(|e| super::Error::git(format!("Not a commit: {e}")))?;

            let tree = commit
                .tree()
                .map_err(|e| super::Error::git(format!("Failed to get tree: {e}")))?;
            if directory.as_os_str().is_empty() {
                tree.id().as_bytes().to_vec()
            } else {
                let entry = tree
                    .lookup_entry_by_path(&directory)
                    .map_err(|e| {
                        super::Error::git(format!("Failed to lookup {}: {e}", directory.display()))
                    })?
                    .filter(|entry| entry.mode().is_tree());
                match entry {
                    Some(entry) => entry.object_id().as_bytes().to_vec(),
                    None => return Ok(None),
                }
            }
        };

        Ok(Some(Self {
            repo_path: repo_path.to_path_buf(),
            repo: repo.into_sync(),
            tree_id,
        }))
    }

    /// Get the repository path.
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// Get the tree ID bytes.
    pub fn tree_id(&self) -> &[u8] {
        &self.tree_id
    }

    /// List all files in the tree (recursively).
    pub fn list_files(&self) -> Result<Vec<PathBuf>> {
        let repo = self.repo.to_thread_local();

        let tree_oid = gix::ObjectId::from_bytes_or_panic(&self.tree_id);
        let tree = repo
            .find_object(tree_oid)
            .map_err(|e| super::Error::git(format!("Failed to find tree: {e}")))?
            .try_into_tree()
            .map_err(|e| super::Error::git(format!("Not a tree: {e}")))?;

        let mut files = Vec::new();
        self.collect_files(&repo, &tree, PathBuf::new(), &mut files)?;
        Ok(files)
    }

    fn collect_files(
        &self,
        repo: &gix::Repository,
        tree: &gix::Tree<'_>,
        prefix: PathBuf,
        files: &mut Vec<PathBuf>,
    ) -> Result<()> {
        for entry in tree.iter() {
            let entry =
                entry.map_err(|e| super::Error::git(format!("Failed to read entry: {e}")))?;
            let name = entry.filename().to_string();
            let path = prefix.join(&name);

            if entry.mode().is_tree() {
                // Recurse into subdirectory
                let subtree = repo
                    .find_object(entry.oid())
                    .map_err(|e| super::Error::git(format!("Failed to find subtree: {e}")))?
                    .try_into_tree()
                    .map_err(|e| super::Error::git(format!("Not a tree: {e}")))?;
                self.collect_files(repo, &subtree, path, files)?;
            } else if entry.mode().is_blob() {
                files.push(path);
            }
        }
        Ok(())
    }
}

impl ContentSource for TreeSource {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let path_str = path.to_string_lossy();

        let repo = self.repo.to_thread_local();

        let tree_oid = gix::ObjectId::from_bytes_or_panic(&self.tree_id);

        // Get the tree
        let tree = repo
            .find_object(tree_oid)
            .map_err(|e| super::Error::git(format!("Failed to find tree: {e}")))?
            .try_into_tree()
            .map_err(|e| super::Error::git(format!("Not a tree: {e}")))?;

        // Find the entry in the tree
        let entry = tree
            .lookup_entry_by_path(path_str.as_ref())
            .map_err(|e| super::Error::git(format!("Failed to lookup {path_str}: {e}")))?
            .ok_or_else(|| super::Error::git(format!("File not found in tree: {path_str}")))?;

        // Get the blob content
        let object = entry
            .object()
            .map_err(|e| super::Error::git(format!("Failed to get object: {e}")))?;

        let blob = object
            .try_into_blob()
            .map_err(|_| super::Error::git(format!("Not a blob: {path_str}")))?;

        Ok(blob.data.to_vec())
    }

    fn list_directory(&self, directory: &Path) -> Result<Vec<PathBuf>> {
        let repo = self.repo.to_thread_local();
        let tree_oid = gix::ObjectId::from_bytes_or_panic(&self.tree_id);
        let mut tree = repo
            .find_object(tree_oid)
            .map_err(|e| super::Error::git(format!("Failed to find tree: {e}")))?
            .try_into_tree()
            .map_err(|e| super::Error::git(format!("Not a tree: {e}")))?;
        if !directory.as_os_str().is_empty() {
            let path = directory.to_string_lossy();
            let entry = tree
                .lookup_entry_by_path(path.as_ref())
                .map_err(|e| super::Error::git(format!("Failed to lookup {path}: {e}")))?;
            let subtree = entry
                .filter(|entry| entry.mode().is_tree())
                .and_then(|entry| entry.object().ok())
                .and_then(|object| object.try_into_tree().ok());
            let Some(subtree) = subtree else {
                return Ok(Vec::new());
            };
            tree = subtree;
        }
        let mut files = Vec::new();
        for entry in tree.iter() {
            let entry =
                entry.map_err(|e| super::Error::git(format!("Failed to read entry: {e}")))?;
            if entry.mode().is_blob() {
                files.push(directory.join(entry.filename().to_string()));
            }
        }
        files.sort();
        Ok(files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn init_git_repo(path: &std::path::Path) {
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

    fn commit_file(
        path: &std::path::Path,
        filename: &str,
        content: &[u8],
        message: &str,
    ) -> String {
        std::fs::write(path.join(filename), content).unwrap();
        Command::new("git")
            .args(["add", filename])
            .current_dir(path)
            .output()
            .expect("failed to add file");
        Command::new("git")
            .args(["commit", "-m", message])
            .current_dir(path)
            .output()
            .expect("failed to commit");
        // Get the commit SHA
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(path)
            .output()
            .expect("failed to get HEAD");
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn test_filesystem_source_reads_existing_file() {
        // Create a temp file
        let temp_dir = tempfile::tempdir().unwrap();
        let file_path = temp_dir.path().join("test.txt");
        std::fs::write(&file_path, b"hello world").unwrap();

        // FilesystemSource should read it
        let source = FilesystemSource::new(temp_dir.path());
        let content = source.read(Path::new("test.txt")).unwrap();

        assert_eq!(content, b"hello world");
    }

    #[test]
    fn test_filesystem_source_returns_error_for_missing_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let source = FilesystemSource::new(temp_dir.path());

        let result = source.read(Path::new("nonexistent.txt"));
        assert!(result.is_err());
    }

    #[test]
    fn test_filesystem_source_reads_nested_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        let nested_dir = temp_dir.path().join("src").join("lib");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let file_path = nested_dir.join("main.rs");
        std::fs::write(&file_path, b"fn main() {}").unwrap();

        let source = FilesystemSource::new(temp_dir.path());
        let content = source.read(Path::new("src/lib/main.rs")).unwrap();

        assert_eq!(content, b"fn main() {}");
    }

    #[test]
    fn test_tree_source_reads_file_at_commit() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        // Create first commit with a file
        let sha1 = commit_file(temp_dir.path(), "test.txt", b"version 1", "First commit");

        // Create second commit with modified file
        let _sha2 = commit_file(temp_dir.path(), "test.txt", b"version 2", "Second commit");

        // TreeSource should read the file at the FIRST commit (historical)
        let source = TreeSource::new(temp_dir.path(), &sha1).unwrap();
        let content = source.read(Path::new("test.txt")).unwrap();

        assert_eq!(content, b"version 1");
    }

    #[test]
    fn test_tree_source_reads_file_at_different_commit() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        let sha1 = commit_file(temp_dir.path(), "test.txt", b"version 1", "First commit");
        let sha2 = commit_file(temp_dir.path(), "test.txt", b"version 2", "Second commit");

        // Read from first commit
        let source1 = TreeSource::new(temp_dir.path(), &sha1).unwrap();
        assert_eq!(source1.read(Path::new("test.txt")).unwrap(), b"version 1");

        // Read from second commit
        let source2 = TreeSource::new(temp_dir.path(), &sha2).unwrap();
        assert_eq!(source2.read(Path::new("test.txt")).unwrap(), b"version 2");
    }

    #[test]
    fn test_tree_source_returns_error_for_missing_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        let sha = commit_file(temp_dir.path(), "exists.txt", b"content", "Commit");

        let source = TreeSource::new(temp_dir.path(), &sha).unwrap();
        let result = source.read(Path::new("nonexistent.txt"));
        assert!(result.is_err());
    }

    #[test]
    fn test_tree_source_reads_nested_file() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        // Create nested directory and file
        let nested_dir = temp_dir.path().join("src").join("lib");
        std::fs::create_dir_all(&nested_dir).unwrap();
        std::fs::write(nested_dir.join("main.rs"), b"fn main() {}").unwrap();

        Command::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "Add nested file"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to commit");
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to get HEAD");
        let sha = String::from_utf8(output.stdout).unwrap().trim().to_string();

        let source = TreeSource::new(temp_dir.path(), &sha).unwrap();
        let content = source.read(Path::new("src/lib/main.rs")).unwrap();

        assert_eq!(content, b"fn main() {}");
    }

    #[test]
    fn test_tree_source_of_a_directory_has_the_paths_of_that_directory() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());
        let before = commit_file(temp_dir.path(), "top.rb", b"top", "Add top");
        let sub = temp_dir.path().join("sub");
        std::fs::create_dir_all(sub.join("lib")).unwrap();
        commit_file(temp_dir.path(), "sub/a.rb", b"a", "Add a");
        let sha = commit_file(temp_dir.path(), "sub/lib/b.rb", b"b", "Add b");

        let tree = TreeSource::new(&sub, &sha).unwrap();
        assert_eq!(
            tree.list_files().unwrap(),
            [PathBuf::from("a.rb"), PathBuf::from("lib/b.rb")]
        );
        assert_eq!(tree.read(Path::new("lib/b.rb")).unwrap(), b"b");
        assert!(tree.read(Path::new("top.rb")).is_err());

        assert!(TreeSource::find(&sub, &before).unwrap().is_none());
        let error = TreeSource::new(&sub, &before).err().unwrap().to_string();
        assert!(error.contains("does not exist in"), "{error}");
    }

    #[test]
    fn test_sources_list_the_files_of_one_directory() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());
        std::fs::create_dir_all(temp_dir.path().join("gem/lib")).unwrap();
        commit_file(
            temp_dir.path(),
            "gem/shop.gemspec",
            b"",
            "Add specification",
        );
        commit_file(temp_dir.path(), "gem/lib/shop.rb", b"", "Add library");
        let sha = commit_file(temp_dir.path(), "top.rb", b"", "Add top");
        std::fs::write(temp_dir.path().join("gem/later.gemspec"), b"").unwrap();

        let tree = TreeSource::new(temp_dir.path(), &sha).unwrap();
        let disk = FilesystemSource::new(temp_dir.path());

        assert_eq!(
            tree.list_directory(Path::new("gem")).unwrap(),
            [PathBuf::from("gem/shop.gemspec")]
        );
        assert_eq!(
            tree.list_directory(Path::new("")).unwrap(),
            [PathBuf::from("top.rb")]
        );
        assert!(tree.list_directory(Path::new("none")).unwrap().is_empty());
        assert_eq!(
            disk.list_directory(Path::new("gem")).unwrap(),
            [
                PathBuf::from("gem/later.gemspec"),
                PathBuf::from("gem/shop.gemspec")
            ]
        );
        assert!(disk.list_directory(Path::new("none")).unwrap().is_empty());
    }

    #[test]
    fn test_tree_source_lists_files() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        // Create several files
        std::fs::write(temp_dir.path().join("README.md"), b"# Hello").unwrap();
        std::fs::write(temp_dir.path().join("main.rs"), b"fn main() {}").unwrap();
        let src_dir = temp_dir.path().join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("lib.rs"), b"pub mod foo;").unwrap();

        Command::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "Add files"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to commit");
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to get HEAD");
        let sha = String::from_utf8(output.stdout).unwrap().trim().to_string();

        let source = TreeSource::new(temp_dir.path(), &sha).unwrap();
        let files = source.list_files().unwrap();

        assert!(files.contains(&PathBuf::from("README.md")));
        assert!(files.contains(&PathBuf::from("main.rs")));
        assert!(files.contains(&PathBuf::from("src/lib.rs")));
        assert_eq!(files.len(), 3);
    }

    #[test]
    fn test_tree_source_lists_files_at_historical_commit() {
        let temp_dir = tempfile::tempdir().unwrap();
        init_git_repo(temp_dir.path());

        // First commit: one file
        std::fs::write(temp_dir.path().join("first.txt"), b"first").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "First commit"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to commit");
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to get HEAD");
        let sha1 = String::from_utf8(output.stdout).unwrap().trim().to_string();

        // Second commit: add another file
        std::fs::write(temp_dir.path().join("second.txt"), b"second").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "Second commit"])
            .current_dir(temp_dir.path())
            .output()
            .expect("failed to commit");

        // List files at first commit - should only have one file
        let source = TreeSource::new(temp_dir.path(), &sha1).unwrap();
        let files = source.list_files().unwrap();

        assert_eq!(files.len(), 1);
        assert!(files.contains(&PathBuf::from("first.txt")));
    }
}
