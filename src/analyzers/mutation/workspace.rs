//! The private copy of the checkout in which a worker changes files.
//!
//! A mutation run does not write to the checkout of the user. Each worker has
//! its own copy, thus a test command sees one mutant only, and a run that
//! stops at any moment leaves the checkout as it was.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use rayon::prelude::*;

use crate::core::{Error, Result};

/// The copies that exist now. The interrupt gate removes them before the
/// process stops, because the process then drops no value.
static ACTIVE_WORKSPACES: LazyLock<parking_lot::Mutex<BTreeSet<PathBuf>>> =
    LazyLock::new(|| parking_lot::Mutex::new(BTreeSet::new()));

/// The number of times that the interrupt gate removes the copies. A copy
/// operation that runs on a different thread can write a file in that time.
const REMOVE_ATTEMPTS: usize = 50;

/// One copy of the checkout.
#[derive(Debug)]
pub struct Workspace {
    directory: tempfile::TempDir,
    root: PathBuf,
}

impl Workspace {
    /// Copy the checkout that contains `project`, which is a directory.
    ///
    /// The copy starts at the top directory of the git work tree, thus a test
    /// can read a file above `project`. Without git, the copy has `project`
    /// only. The copy has the files that git ignores, for example installed
    /// packages. It does not have the cache directories that contain
    /// `CACHEDIR.TAG`, for example `target` of Cargo.
    pub fn copy_of(project: &Path) -> Result<Self> {
        let project = project.canonicalize().map_err(Error::Io)?;
        let tree = work_tree(&project);
        let mut workspace = Self::empty()?;
        let top = workspace.root.clone();
        if let Ok(below) = project.strip_prefix(&tree) {
            workspace.root = top.join(below);
        }
        copy_directory(&tree, &tree, &top).map_err(|error| {
            Error::analysis(format!(
                "Failed to copy {} to {}: {error}",
                tree.display(),
                top.display()
            ))
        })?;
        Ok(workspace)
    }

    /// An empty private directory. The drop of the value removes it, and also
    /// the interrupt gate.
    pub fn empty() -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("omen-mutation-tree-")
            .tempdir()
            .map_err(Error::Io)?;
        let root = directory.path().canonicalize().map_err(Error::Io)?;
        ACTIVE_WORKSPACES.lock().insert(root.clone());
        Ok(Self { directory, root })
    }

    /// The directory of the copy that has the files of the project.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The directory that a copy has: the top of the git work tree that contains
/// `project`, or `project` without git. `project` is a canonical path.
pub(super) fn work_tree(project: &Path) -> PathBuf {
    crate::git::GitRepo::open(project)
        .ok()
        .and_then(|repository| repository.root().canonicalize().ok())
        .filter(|tree| project.starts_with(tree))
        .unwrap_or_else(|| project.to_path_buf())
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let mut active = ACTIVE_WORKSPACES.lock();
        if let Ok(top) = self.directory.path().canonicalize() {
            let _ = remove_tree(&top);
            active.remove(&top);
        }
    }
}

/// Remove each copy. The interrupt gate calls this function after it stopped
/// the test commands.
pub(super) fn remove_active_workspaces() {
    let active = ACTIVE_WORKSPACES.lock();
    for top in active.iter() {
        for _ in 0..REMOVE_ATTEMPTS {
            let _ = remove_tree(top);
            if !top.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Remove a directory. A test can make a directory that does not permit a
/// change, for example the module cache of Go.
fn remove_tree(top: &Path) -> io::Result<()> {
    match fs::remove_dir_all(top) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            permit_changes(top);
            fs::remove_dir_all(top)
        }
        _ => Ok(()),
    }
}

/// Let the owner change `directory` and each directory below it.
fn permit_changes(directory: &Path) {
    let _ = set_directory_mode(directory, 0);
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            permit_changes(&entry.path());
        }
    }
}

/// Set the mode of a directory. The owner can always change the directory.
#[cfg(unix)]
fn set_directory_mode(directory: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(directory, fs::Permissions::from_mode(mode | 0o700))
}

#[cfg(not(unix))]
fn set_directory_mode(_directory: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Copy the entries of `source` into the directory `target`, which exists.
/// `tree` is the top directory of the checkout.
fn copy_directory(tree: &Path, source: &Path, target: &Path) -> io::Result<()> {
    let entries: Vec<fs::DirEntry> = fs::read_dir(source)?.collect::<io::Result<_>>()?;
    entries.par_iter().try_for_each(|entry| {
        if super::safety::is_interrupted() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "the mutation run got an interrupt",
            ));
        }
        let from = entry.path();
        let to = target.join(entry.file_name());
        let copied = copy_entry(tree, &from, &to, entry.file_type()?);
        match copied {
            // The clean run then tells if the tests need this file.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                eprintln!(
                    "Warning: the mutation copy does not have {}: {error}",
                    from.display()
                );
                Ok(())
            }
            // A different program removed the file during the copy.
            Err(error) if error.kind() == io::ErrorKind::NotFound && !from.exists() => Ok(()),
            other => other,
        }
    })
}

fn copy_entry(tree: &Path, from: &Path, to: &Path, kind: fs::FileType) -> io::Result<()> {
    if kind.is_symlink() {
        return copy_symlink(tree, from, to);
    }
    if kind.is_dir() {
        if is_cache_directory(from) || is_workspace(from) {
            return Ok(());
        }
        fs::create_dir(to)?;
        if from.parent() == Some(tree) && from.file_name().is_some_and(|name| name == ".git") {
            copy_git_directory(tree, from, to)?;
        } else {
            copy_directory(tree, from, to)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            set_directory_mode(to, fs::metadata(from)?.permissions().mode())?;
        }
        return Ok(());
    }
    // A linked work tree has a `.git` file that names the repository of the
    // user. A git command of a test must not change that repository.
    let is_git_file =
        from.parent() == Some(tree) && from.file_name().is_some_and(|name| name == ".git");
    if !kind.is_file() || is_git_file {
        return Ok(());
    }
    fs::copy(from, to)?;
    // A build tool compares the times of its files.
    fs::File::open(to)?.set_modified(fs::metadata(from)?.modified()?)
}

/// A cache that its tool can make again. A Python virtual environment also
/// has the tag, but the tests cannot run without it.
fn is_cache_directory(directory: &Path) -> bool {
    directory.join("CACHEDIR.TAG").is_file() && !directory.join("pyvenv.cfg").is_file()
}

/// A copy of a mutation run, when the temporary directory is in the checkout.
fn is_workspace(directory: &Path) -> bool {
    ACTIVE_WORKSPACES.lock().contains(directory)
}

/// Copy the repository, but not its objects. The copy reads the objects from
/// the repository of the user, and writes new objects into its own directory.
fn copy_git_directory(tree: &Path, from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name != "objects" {
            copy_entry(tree, &entry.path(), &to.join(name), entry.file_type()?)?;
        }
    }
    let objects = to.join("objects");
    fs::create_dir_all(objects.join("info"))?;
    fs::create_dir_all(objects.join("pack"))?;
    let mut alternates = from.join("objects").into_os_string();
    alternates.push("\n");
    fs::write(
        objects.join("info/alternates"),
        alternates.as_encoded_bytes(),
    )
}

/// Copy a symlink. A link to a file of the checkout names the same file of
/// the copy, and a link to a different place names that place.
fn copy_symlink(tree: &Path, from: &Path, to: &Path) -> io::Result<()> {
    let target = fs::read_link(from)?;
    let directory = from.parent().unwrap_or(tree);
    let resolved = without_dots(&directory.join(&target));
    let target = match resolved.strip_prefix(tree) {
        Ok(_) if target.is_relative() => target,
        Ok(below) => {
            let depth = directory
                .strip_prefix(tree)
                .map_or(0, |directory| directory.components().count());
            let mut link: PathBuf = std::iter::repeat_n("..", depth).collect();
            link.push(below);
            if link.as_os_str().is_empty() {
                link.push(".");
            }
            link
        }
        Err(_) => resolved,
    };
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, to);
    #[cfg(windows)]
    return if from.is_dir() {
        std::os::windows::fs::symlink_dir(target, to)
    } else {
        std::os::windows::fs::symlink_file(target, to)
    };
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, to);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// The path without `.` and `..`, from the text of the path only.
pub(super) fn without_dots(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, name: &str, content: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn git(directory: &Path, arguments: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(["-c", "user.email=a@example.com", "-c", "user.name=A"])
            .args(arguments)
            .current_dir(directory)
            .output()
            .unwrap();
        assert!(output.status.success(), "{arguments:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn test_a_change_in_the_copy_does_not_change_the_checkout() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), "src/lib.rs", "one");
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(checkout.path().join("src/lib.rs"))
            .unwrap()
            .set_modified(modified)
            .unwrap();

        let copy = Workspace::copy_of(checkout.path()).unwrap();
        let file = copy.root().join("src/lib.rs");

        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), modified);
        fs::write(&file, "two").unwrap();
        assert_eq!(
            fs::read_to_string(checkout.path().join("src/lib.rs")).unwrap(),
            "one"
        );
    }

    #[test]
    fn test_the_drop_removes_the_copy() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), "a.py", "");
        let copy = Workspace::copy_of(checkout.path()).unwrap();
        let root = copy.root().to_path_buf();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            write(&root, "cache/file", "");
            fs::set_permissions(root.join("cache"), fs::Permissions::from_mode(0o500)).unwrap();
        }

        drop(copy);

        assert!(!root.exists());
        assert!(!is_workspace(&root));
    }

    #[test]
    fn test_the_copy_starts_at_the_top_of_the_work_tree() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), "shared/data.txt", "data");
        write(checkout.path(), "app/main.go", "package main");
        git(checkout.path(), &["init", "-q"]);

        let copy = Workspace::copy_of(&checkout.path().join("app")).unwrap();

        assert!(copy.root().join("main.go").is_file());
        assert_eq!(
            fs::read_to_string(copy.root().join("../shared/data.txt")).unwrap(),
            "data"
        );
    }

    #[test]
    fn test_a_git_command_in_the_copy_does_not_change_the_repository() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), "a.txt", "one");
        git(checkout.path(), &["init", "-q"]);
        git(checkout.path(), &["add", "."]);
        git(checkout.path(), &["commit", "-qm", "first"]);

        let copy = Workspace::copy_of(checkout.path()).unwrap();
        write(copy.root(), "a.txt", "two");
        git(copy.root(), &["commit", "-qam", "second"]);

        let subjects = |directory: &Path| git(directory, &["log", "--format=%s"]);
        assert_eq!(subjects(copy.root()), "second\nfirst\n");
        assert_eq!(subjects(checkout.path()), "first\n");
        assert_eq!(git(checkout.path(), &["status", "--porcelain"]), "");
    }

    #[test]
    fn test_a_linked_work_tree_gives_a_copy_without_git() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), ".git", "gitdir: /somewhere\n");
        write(checkout.path(), "a.txt", "one");
        let copy = tempfile::tempdir().unwrap();

        copy_directory(checkout.path(), checkout.path(), copy.path()).unwrap();

        assert!(copy.path().join("a.txt").is_file());
        assert!(!copy.path().join(".git").exists());
    }

    #[test]
    fn test_the_copy_has_a_virtual_environment_and_no_build_cache() {
        let checkout = tempfile::tempdir().unwrap();
        write(checkout.path(), "target/CACHEDIR.TAG", "");
        write(checkout.path(), "target/debug/app", "");
        write(checkout.path(), ".venv/CACHEDIR.TAG", "");
        write(checkout.path(), ".venv/pyvenv.cfg", "");

        let copy = Workspace::copy_of(checkout.path()).unwrap();

        assert!(!copy.root().join("target").exists());
        assert!(copy.root().join(".venv/pyvenv.cfg").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn test_a_symlink_names_the_file_of_the_copy() {
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().unwrap();
        let parent = parent.path().canonicalize().unwrap();
        let checkout = parent.join("checkout");
        write(&parent, "outside.txt", "outside");
        write(&checkout, "real/file.txt", "inside");
        symlink(checkout.join("real"), checkout.join("absolute")).unwrap();
        fs::create_dir(checkout.join("deep")).unwrap();
        symlink(checkout.join("real/file.txt"), checkout.join("deep/file")).unwrap();
        symlink("real", checkout.join("relative")).unwrap();
        symlink("../outside.txt", checkout.join("away")).unwrap();

        let copy = Workspace::copy_of(&checkout).unwrap();
        fs::write(copy.root().join("real/file.txt"), "changed").unwrap();

        for name in ["absolute/file.txt", "deep/file", "relative/file.txt"] {
            assert_eq!(
                fs::read_to_string(copy.root().join(name)).unwrap(),
                "changed",
                "{name}"
            );
        }
        assert_eq!(
            fs::read_to_string(copy.root().join("away")).unwrap(),
            "outside"
        );
    }

    #[test]
    fn test_the_copy_does_not_contain_itself() {
        let checkout = tempfile::tempdir().unwrap();
        let top = checkout.path().canonicalize().unwrap();
        let inner = top.join("omen-mutation-tree-x");
        fs::create_dir(&inner).unwrap();
        ACTIVE_WORKSPACES.lock().insert(inner.clone());
        let copy = tempfile::tempdir().unwrap();

        let result = copy_directory(&top, &top, copy.path());
        ACTIVE_WORKSPACES.lock().remove(&inner);

        result.unwrap();
        assert!(!copy.path().join("omen-mutation-tree-x").exists());
    }
}
