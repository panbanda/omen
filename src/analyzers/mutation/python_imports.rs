//! The files that the tests of a Python project import.
//!
//! A mutant is in a copy of the checkout. A virtual environment can have the
//! absolute path of the checkout, for example in the `.pth` file of an editable
//! installation. The tests then import the clean code, and each mutant survives.
//! Thus the clean run of the tests records the file of each imported module. The
//! record is exact for each way to select an environment, because Python itself
//! gives it.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::core::{Error, Language, Result};

use super::workspace::{without_dots, work_tree, Workspace};

/// The module that Python runs at its start, from the first entry of `PYTHONPATH`.
const TRACE: &str = include_str!("python_trace.py");

/// The trace of the imports of one mutation run.
#[derive(Debug)]
pub struct PythonImports {
    /// The Python files that have a mutant, relative to the project.
    files: Vec<PathBuf>,
    /// The project in the checkout.
    project: PathBuf,
    /// The part of the checkout that a copy has.
    tree: PathBuf,
    directory: Workspace,
}

/// The files with a mutant that the tests imported.
#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    /// The files from the copy.
    pub from_copy: BTreeSet<PathBuf>,
    /// The files from the checkout, and for each the names of its module.
    pub from_checkout: BTreeMap<PathBuf, BTreeSet<String>>,
}

impl PythonImports {
    /// The trace for the files with a mutant. Without a Python file, there is none.
    pub fn new<'a>(
        project: &Path,
        files: impl Iterator<Item = &'a PathBuf>,
    ) -> Result<Option<Self>> {
        let files: Vec<PathBuf> = files
            .filter(|file| Language::detect(file) == Some(Language::Python))
            .cloned()
            .collect();
        if files.is_empty() {
            return Ok(None);
        }
        let directory = Workspace::empty()?;
        let mut names = Vec::new();
        for file in &files {
            // The path of a link and the path of its file can have different names.
            let real = project.join(file).canonicalize().ok();
            for name in [file.file_name(), real.as_deref().and_then(Path::file_name)] {
                names.extend_from_slice(name.unwrap_or_default().as_encoded_bytes());
                names.push(0);
            }
        }
        // The last name must not be empty.
        names.pop();
        std::fs::write(directory.root().join("names"), names)?;
        std::fs::write(directory.root().join("sitecustomize.py"), TRACE)?;
        let project = project.canonicalize()?;
        Ok(Some(Self {
            files,
            tree: work_tree(&project),
            project,
            directory,
        }))
    }

    /// The directory that must be first in `PYTHONPATH`.
    pub fn directory(&self) -> &Path {
        self.directory.root()
    }

    /// Whether an interpreter loaded the trace.
    pub fn has_interpreter(&self) -> bool {
        self.directory().join("started").exists()
    }

    /// The files that the tests imported since the last call. `copy` is the
    /// project in the copy that the tests used.
    pub fn take(&self, copy: &Path) -> Result<Imported> {
        let log = self.directory().join("log");
        let text = match std::fs::read(&log) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let _ = std::fs::remove_file(&log);

        let by_path = |project: &Path| -> BTreeMap<PathBuf, &PathBuf> {
            self.files
                .iter()
                .filter_map(|file| Some((project.join(file).canonicalize().ok()?, file)))
                .collect()
        };
        let (in_copy, in_checkout) = (by_path(copy), by_path(&self.project));
        let mut imported = Imported::default();
        for line in text.split(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(line);
            let Some((module, path)) = line.trim_end_matches('\r').split_once('\t') else {
                continue;
            };
            let Ok(path) = Path::new(path).canonicalize() else {
                continue;
            };
            if let Some(file) = in_copy.get(&path) {
                imported.from_copy.insert((*file).clone());
            } else if let Some(file) = in_checkout.get(&path) {
                imported
                    .from_checkout
                    .entry((*file).clone())
                    .or_default()
                    .insert(module.to_string());
            }
        }
        Ok(imported)
    }

    /// The directories of a copy that must be in `PYTHONPATH`, relative to the
    /// project, thus that the tests import the files from the copy. A file whose
    /// path does not end with the name of its module has no such directory.
    pub fn search_path(&self, imported: &Imported) -> Vec<PathBuf> {
        let mut directories = BTreeSet::new();
        for (file, modules) in &imported.from_checkout {
            let Ok(path) = self.project.join(file).canonicalize() else {
                continue;
            };
            directories.extend(modules.iter().filter_map(|module| {
                let root = import_root(&path, module)?;
                root.starts_with(&self.tree).then(|| {
                    root.strip_prefix(&self.project).map_or_else(
                        |_| {
                            let above = self.project.strip_prefix(root);
                            let depth = above.map_or(0, |above| above.components().count());
                            std::iter::repeat_n("..", depth).collect()
                        },
                        Path::to_path_buf,
                    )
                })
            }));
        }
        directories.into_iter().collect()
    }

    /// The files that the tests did not import from the copy.
    pub fn files_without_import(&self, imported: &Imported) -> BTreeSet<PathBuf> {
        self.files
            .iter()
            .filter(|file| !imported.from_copy.contains(*file))
            .cloned()
            .collect()
    }

    /// The error for files that the tests still import from the checkout.
    pub fn error(&self, imported: &Imported) -> Error {
        Error::analysis(format!(
            "The tests import {} from the checkout {}, and not from the copy that has the mutants. Thus the tests cannot kill a mutant in these files, and the run gives no score. The cause can be an editable installation (`pip install -e`, `uv sync`), an absolute path in the test command, or an import hook. Make the tests import the code relative to their working directory, for example with `PYTHONPATH=src` at the start of --test-command.",
            list(imported.from_checkout.keys()),
            self.project.display()
        ))
    }
}

/// The directory from which Python imports `module`, whose file is `path`.
fn import_root<'a>(path: &'a Path, module: &str) -> Option<&'a Path> {
    if module.is_empty() {
        return None;
    }
    let mut rest = path.with_extension("");
    let mut root = path.parent()?;
    let is_package = rest.file_name()? == "__init__";
    if is_package && module.rsplit('.').next() != Some("__init__") {
        rest.pop();
        root = root.parent()?;
    }
    for (number, name) in module.rsplit('.').enumerate() {
        if rest.file_name()? != name {
            return None;
        }
        rest.pop();
        if number > 0 {
            root = root.parent()?;
        }
    }
    Some(root)
}

/// The value of `PYTHONPATH` for a command in `project`: the trace, the
/// directories `search_path` of the project, and the value of the user. Without
/// the first two, the command gets the value of the user.
pub fn python_path(
    trace: Option<&Path>,
    search_path: &[PathBuf],
    project: Option<&Path>,
) -> std::result::Result<Option<OsString>, std::env::JoinPathsError> {
    if trace.is_none() && search_path.is_empty() {
        return Ok(None);
    }
    let user = std::env::var_os("PYTHONPATH").filter(|value| !value.is_empty());
    let own = search_path
        .iter()
        .map(|directory| without_dots(&project.unwrap_or(Path::new("")).join(directory)));
    std::env::join_paths(
        trace
            .map(Path::to_path_buf)
            .into_iter()
            .chain(own)
            .chain(user.iter().flat_map(std::env::split_paths)),
    )
    .map(Some)
}

/// The first five names of a list, and the number of the others.
pub fn list<'a>(files: impl ExactSizeIterator<Item = &'a PathBuf>) -> String {
    let others = files.len().saturating_sub(5);
    let mut text = files
        .take(5)
        .map(|file| file.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if others > 0 {
        text.push_str(&format!(", and {others} other files"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_the_module_name_gives_the_import_root() {
        let cases = [
            ("/c/src/pkg/__init__.py", "pkg", Some("/c/src")),
            ("/c/src/pkg/sub/mod.py", "pkg.sub.mod", Some("/c/src")),
            ("/c/src/pkg/sub/__init__.py", "pkg.sub", Some("/c/src")),
            ("/c/calc.py", "calc", Some("/c")),
            // The import hook gives the directory `lib` a different name.
            ("/c/lib/__init__.py", "pkg", None),
            ("/c/lib/mod.py", "pkg.mod", None),
            ("/c/calc.py", "", None),
            ("/c/calc.py", "__main__", None),
            ("/calc.py", "a.b.calc", None),
        ];
        for (path, module, expected) in cases {
            assert_eq!(
                import_root(Path::new(path), module),
                expected.map(Path::new),
                "{path} {module}"
            );
        }
    }

    #[test]
    fn test_a_list_has_five_names_at_most() {
        let files: Vec<PathBuf> = (0..7).map(|n| PathBuf::from(format!("{n}.py"))).collect();
        assert_eq!(list(files[..2].iter()), "0.py, 1.py");
        assert_eq!(
            list(files.iter()),
            "0.py, 1.py, 2.py, 3.py, 4.py, and 2 other files"
        );
    }

    #[test]
    fn test_the_import_path_is_relative_to_the_project() {
        let directory = tempfile::tempdir().unwrap();
        let checkout = directory.path().canonicalize().unwrap().join("repo");
        for directory in ["app/src/pkg", "app/lib"] {
            std::fs::create_dir_all(checkout.join(directory)).unwrap();
        }
        let files = ["src/pkg/__init__.py", "lib/x.py"].map(PathBuf::from);
        for file in &files {
            std::fs::write(checkout.join("app").join(file), "").unwrap();
        }
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&checkout)
            .status()
            .unwrap();
        assert!(status.success());
        let imports = PythonImports::new(&checkout.join("app"), files.iter())
            .unwrap()
            .unwrap();
        let path = |modules: [&str; 2]| {
            let from_checkout = files
                .iter()
                .cloned()
                .zip(modules.map(|module| BTreeSet::from([module.to_string()])))
                .collect();
            imports.search_path(&Imported {
                from_checkout,
                ..Imported::default()
            })
        };
        assert_eq!(path(["pkg", "app.lib.x"]), ["..", "src"].map(PathBuf::from));
        assert_eq!(path(["src.pkg", "other.x"]), [PathBuf::from("")]);
        // The directory above the checkout is not in the copy.
        assert_eq!(path(["pkg", "repo.app.lib.x"]), [PathBuf::from("src")]);
    }

    #[test]
    fn test_a_run_without_a_python_file_has_no_trace() {
        let checkout = tempfile::tempdir().unwrap();
        let files = [PathBuf::from("a.rb")];
        assert!(PythonImports::new(checkout.path(), files.iter())
            .unwrap()
            .is_none());
    }
}
