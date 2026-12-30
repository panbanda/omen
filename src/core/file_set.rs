//! File set for collecting files to analyze.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use globset::{Glob, GlobMatcher, GlobSet, GlobSetBuilder};
use ignore::{WalkBuilder, WalkState};

use super::language::unsupported_language;
use super::progress::{create_spinner, is_tty};
use super::{Error, Language, Result};
use crate::config::Config;

/// A set of files to analyze, respecting .gitignore.
#[derive(Debug, Clone)]
pub struct FileSet {
    /// Root directory.
    root: PathBuf,
    /// The files of a language, in path order.
    files: Vec<PathBuf>,
    /// The Vue components, in path order. Only the index reads them, see
    /// `index_files`. The other analyses read the files of a language.
    components: Vec<PathBuf>,
    /// The files of a programming language that omen does not support, in path
    /// order. No analysis reads them, and a report gives their number.
    unsupported: Vec<PathBuf>,
    /// Excluded patterns.
    #[allow(dead_code)]
    exclude_patterns: Vec<String>,
}

impl FileSet {
    /// Create a file set from a directory path.
    pub fn from_path(path: impl AsRef<Path>, config: &Config) -> Result<Self> {
        Self::from_path_with_patterns(
            path,
            config.exclude_patterns.clone(),
            !config.include_generated,
        )
    }

    /// Create a file set from a directory path without config.
    pub fn from_path_default(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_path_with_patterns(path, Vec::new(), true)
    }

    /// Create a file set from an existing list of files.
    /// Files are sorted for deterministic ordering.
    pub fn from_files(root: PathBuf, files: Vec<PathBuf>) -> Self {
        Self::new(root, files, Vec::new())
    }

    fn new(root: PathBuf, all: Vec<PathBuf>, exclude_patterns: Vec<String>) -> Self {
        let (mut unsupported, supported): (Vec<PathBuf>, Vec<PathBuf>) = all
            .into_iter()
            .partition(|path| unsupported_language(path).is_some());
        let (mut components, mut files): (Vec<PathBuf>, Vec<PathBuf>) = supported
            .into_iter()
            .partition(|path| crate::parser::vue::is_component(path));
        files.sort();
        components.sort();
        unsupported.sort();
        Self {
            root,
            files,
            components,
            unsupported,
            exclude_patterns,
        }
    }

    /// The files that the index reads: the files of a language and the
    /// components.
    fn indexed(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.iter().chain(&self.components)
    }

    /// The set of the files for which `keep` is true.
    pub(crate) fn retain(&self, keep: impl Fn(&Path) -> bool) -> Self {
        let kept = |files: &[PathBuf]| -> Vec<PathBuf> {
            files.iter().filter(|file| keep(file)).cloned().collect()
        };
        Self {
            root: self.root.clone(),
            files: kept(&self.files),
            components: kept(&self.components),
            unsupported: kept(&self.unsupported),
            exclude_patterns: self.exclude_patterns.clone(),
        }
    }

    /// Create a file set from a TreeSource (git tree at a specific commit).
    /// Only includes files with recognized source code languages.
    pub fn from_tree_source(tree_source: &super::TreeSource, config: &Config) -> Result<Self> {
        let all_files = tree_source.list_files()?;

        // Pre-compile glob patterns for exclusion
        let exclude_globs = build_glob_set(&config.exclude_patterns)?;

        // Filter to supported languages and apply exclusions
        let files: Vec<PathBuf> = all_files
            .into_iter()
            .filter(|path| {
                // Only include files with a language that omen knows
                if !is_known_source(path) {
                    return false;
                }
                // The walk skips hidden entries, so the tree must too.
                if has_hidden_component(path) {
                    return false;
                }
                // Exclude built/minified assets
                if !config.include_generated
                    && (is_built_asset(path) || is_default_ignored_path(path))
                {
                    return false;
                }
                // Check exclude patterns
                let path_str = path.to_string_lossy();
                !exclude_globs.is_match(&*path_str)
            })
            .collect();

        // Use a placeholder root since files are relative paths from tree
        let root = PathBuf::from(".");
        Ok(Self::from_files(root, files))
    }

    /// Create a file set with custom exclude patterns.
    pub fn from_path_with_patterns(
        path: impl AsRef<Path>,
        exclude_patterns: Vec<String>,
        exclude_built_assets: bool,
    ) -> Result<Self> {
        let root = path.as_ref().canonicalize()?;

        let spinner = if is_tty() {
            let s = create_spinner("Scanning files...");
            Some(s)
        } else {
            None
        };

        let walker = WalkBuilder::new(&root)
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .build_parallel();

        // Pre-compile glob patterns once for efficient matching
        let exclude_globs = build_glob_set(&exclude_patterns)?;

        let files_mutex = Mutex::new(Vec::new());
        walker.run(|| {
            let files_mutex = &files_mutex;
            let exclude_globs = &exclude_globs;
            let spinner = &spinner;
            let root = &root;
            Box::new(move |entry| {
                let entry = match entry {
                    Ok(e) => e,
                    Err(_) => return WalkState::Continue,
                };

                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    return WalkState::Continue;
                }

                let path = entry.path();

                if !is_known_source(path) {
                    return WalkState::Continue;
                }

                if exclude_built_assets && is_built_asset(path) {
                    return WalkState::Continue;
                }

                // Match exclude patterns against relative path so that
                // patterns like "tests/**" work regardless of absolute root.
                let rel_path = path.strip_prefix(root).unwrap_or(path);
                if exclude_built_assets && is_default_ignored_path(rel_path) {
                    return WalkState::Continue;
                }

                let rel_str = rel_path.to_string_lossy();
                if exclude_globs.is_match(&*rel_str) {
                    return WalkState::Continue;
                }

                let owned = entry.into_path();
                let owned = owned
                    .strip_prefix(root)
                    .map(|p| p.to_path_buf())
                    .unwrap_or(owned);
                let mut locked = files_mutex.lock().expect("file_set mutex poisoned");
                locked.push(owned);

                if let Some(ref s) = spinner {
                    let count = locked.len();
                    if count % 100 == 0 {
                        s.set_message(format!("Scanning files... {count} found"));
                    }
                }

                WalkState::Continue
            })
        });
        let files = files_mutex.into_inner().expect("file_set mutex poisoned");
        let set = Self::new(root, files, exclude_patterns);

        if let Some(s) = spinner {
            s.finish_with_message(format!("Found {} source files", set.files.len()));
        }

        Ok(set)
    }

    /// Get the root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Get all files in the set.
    pub fn files(&self) -> &[PathBuf] {
        &self.files
    }

    /// The Vue components of the set.
    pub fn components(&self) -> &[PathBuf] {
        &self.components
    }

    /// The files of a programming language that omen does not support.
    pub fn unsupported(&self) -> &[PathBuf] {
        &self.unsupported
    }

    /// The files that the index reads: the files of a language and the Vue
    /// components, in path order.
    pub fn index_files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = self.indexed().cloned().collect();
        files.sort();
        files
    }

    /// Get the number of files.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Check if the file set is empty.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Iterate over files.
    pub fn iter(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.iter()
    }

    /// Filter files by language.
    pub fn filter_by_language(&self, lang: Language) -> Vec<&PathBuf> {
        self.files
            .iter()
            .filter(|f| Language::detect(f) == Some(lang))
            .collect()
    }

    /// Filter files by the pattern of `--glob`, returning a new FileSet. A
    /// pattern that is not a glob is an error.
    pub fn filter_by_glob(&self, pattern: &str) -> Result<Self> {
        let glob = flag_glob("--glob", pattern)?;
        Ok(self.retain(|file| agrees_with(&glob, file)))
    }

    /// Filter files by exact relative paths, returning a new FileSet.
    pub fn filter_by_paths(&self, paths: &[PathBuf]) -> Self {
        let wanted: std::collections::HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        self.retain(|file| wanted.contains(file))
    }

    /// The files that the filters of a command select.
    pub fn select(&self, selection: &super::Selection) -> Self {
        self.retain(|file| selection.contains(file))
    }

    /// The filters select a source file of the set.
    pub fn has_selected(&self, selection: &super::Selection) -> bool {
        self.indexed().any(|file| selection.contains(file))
    }

    /// The set with `file`, a path from the root. A caller that names one file
    /// reads it also when the walk ignores it.
    pub fn with_file(mut self, file: PathBuf) -> Self {
        let known = || self.indexed().chain(&self.unsupported);
        if !known().any(|known| *known == file) {
            let files = known().cloned().chain([file]).collect();
            self = Self::new(self.root.clone(), files, self.exclude_patterns.clone());
        }
        self
    }

    /// Exclude files matching the pattern of `--exclude`, returning a new
    /// FileSet. A pattern that is not a glob is an error.
    pub fn exclude_by_glob(&self, pattern: &str) -> Result<Self> {
        let glob = flag_glob("--exclude", pattern)?;
        Ok(self.retain(|file| !agrees_with(&glob, file)))
    }

    /// Get files grouped by language.
    pub fn group_by_language(&self) -> std::collections::HashMap<Language, Vec<&PathBuf>> {
        let mut groups = std::collections::HashMap::new();
        for file in &self.files {
            if let Some(lang) = Language::detect(file) {
                groups.entry(lang).or_insert_with(Vec::new).push(file);
            }
        }
        groups
    }

    /// Get relative path from root.
    pub fn relative_path(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.root)
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

impl IntoIterator for FileSet {
    type Item = PathBuf;
    type IntoIter = std::vec::IntoIter<PathBuf>;

    fn into_iter(self) -> Self::IntoIter {
        self.files.into_iter()
    }
}

impl<'a> IntoIterator for &'a FileSet {
    type Item = &'a PathBuf;
    type IntoIter = std::slice::Iter<'a, PathBuf>;

    fn into_iter(self) -> Self::IntoIter {
        self.files.iter()
    }
}

/// Check if a file path is a built/minified asset.
///
/// Detects JS/TS family files with `.min`, `.bundle`, `.chunk`, `-min`, `-bundle`,
/// `_min`, or `_bundle` before the final extension (e.g. `lodash.min.js`,
/// `swagger-ui-bundle.js`).
fn is_built_asset(path: &Path) -> bool {
    const BUILT_SUFFIXES: &[&str] = &[
        ".min", ".bundle", ".chunk", "-min", "-bundle", "_min", "_bundle",
    ];
    const JS_TS_EXTENSIONS: &[&str] = &["js", "mjs", "cjs", "jsx", "ts", "tsx", "mts", "cts"];

    let file_name = match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => name,
        None => return false,
    };

    // Check the real extension is JS/TS family
    let ext = match path.extension().and_then(|e| e.to_str()) {
        Some(e) => e,
        None => return false,
    };
    if !JS_TS_EXTENSIONS.contains(&ext) {
        return false;
    }

    // Strip the real extension, then check if the remaining stem ends with a built suffix
    let stem = &file_name[..file_name.len() - ext.len() - 1];
    BUILT_SUFFIXES.iter().any(|suffix| stem.ends_with(suffix))
}

fn has_hidden_component(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.starts_with('.') && name != "." && name != "..")
    })
}

fn is_default_ignored_path(path: &Path) -> bool {
    const DEFAULT_IGNORED_DIRS: &[&str] = &[
        "node_modules",
        "target",
        ".next",
        "dist",
        "build",
        "coverage",
        ".coverage",
        ".turbo",
        "_next",
        ".cache",
        "vendor",
    ];

    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| DEFAULT_IGNORED_DIRS.contains(&name))
    })
}

/// The file has a language that omen supports, or a programming language that
/// omen knows only by name.
fn is_known_source(path: &Path) -> bool {
    Language::is_source_path(path) || unsupported_language(path).is_some()
}

/// A glob of a flag agrees with the path of a file or with its name.
pub(super) fn agrees_with(glob: &GlobMatcher, file: &Path) -> bool {
    glob.is_match(file)
        || file
            .file_name()
            .is_some_and(|name| glob.is_match(Path::new(name)))
}

/// The matcher of the value of a flag.
pub(super) fn flag_glob(flag: &str, pattern: &str) -> Result<GlobMatcher> {
    Glob::new(pattern)
        .map(|glob| glob.compile_matcher())
        .map_err(|error| {
            Error::InvalidArgument(format!(
                "`{flag} {pattern}` is not a glob pattern: {}.",
                error.kind()
            ))
        })
}

/// The matcher of the `exclude` patterns of the configuration.
pub(crate) fn build_glob_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern).map_err(|error| {
            Error::Config(format!(
                "exclude: `{pattern}` is not a glob pattern: {}",
                error.kind()
            ))
        })?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|error| Error::Config(format!("exclude: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_component_is_a_file_of_the_index_only() {
        let set = FileSet::from_files(
            PathBuf::from("."),
            vec![PathBuf::from("b.ts"), PathBuf::from("App.vue")],
        );
        assert_eq!(set.files(), [PathBuf::from("b.ts")]);
        assert_eq!(set.components(), [PathBuf::from("App.vue")]);
        assert_eq!(
            set.index_files(),
            [PathBuf::from("App.vue"), PathBuf::from("b.ts")]
        );
        let filtered = set.filter_by_glob("*.vue").unwrap();
        assert!(filtered.files().is_empty());
        assert_eq!(filtered.components(), [PathBuf::from("App.vue")]);
    }

    #[test]
    fn test_the_walk_finds_components() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("App.vue"),
            "<template><p/></template>\n",
        )
        .unwrap();
        std::fs::write(directory.path().join("a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(directory.path().join("notes.md"), "text\n").unwrap();
        let set = FileSet::from_path_default(directory.path()).unwrap();
        assert_eq!(set.files(), [PathBuf::from("a.ts")]);
        assert_eq!(set.components(), [PathBuf::from("App.vue")]);
    }

    #[test]
    fn test_file_set_empty() {
        let temp = tempfile::tempdir().unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        assert!(file_set.is_empty());
        assert_eq!(file_set.len(), 0);
    }

    #[test]
    fn test_file_set_with_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("main.go"), "package main").unwrap();
        std::fs::write(temp.path().join("lib.rs"), "fn main() {}").unwrap();
        std::fs::write(temp.path().join("README.md"), "# README").unwrap();

        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        assert_eq!(file_set.len(), 2);

        let go_files = file_set.filter_by_language(Language::Go);
        assert_eq!(go_files.len(), 1);

        let rust_files = file_set.filter_by_language(Language::Rust);
        assert_eq!(rust_files.len(), 1);
    }

    #[test]
    fn test_file_set_root() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("main.rs"), "fn main() {}").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        assert_eq!(file_set.root(), temp.path().canonicalize().unwrap());
    }

    #[test]
    fn test_file_set_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("a.rs"), "").unwrap();
        std::fs::write(temp.path().join("b.rs"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        assert_eq!(file_set.files().len(), 2);
    }

    #[test]
    fn test_file_set_iter() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.py"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        assert_eq!(file_set.iter().count(), 1);
    }

    #[test]
    fn test_file_set_into_iter() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.java"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let files: Vec<_> = file_set.into_iter().collect();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn test_file_set_ref_into_iter() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.js"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let files: Vec<_> = (&file_set).into_iter().collect();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn test_file_set_group_by_language() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("a.rs"), "").unwrap();
        std::fs::write(temp.path().join("b.rs"), "").unwrap();
        std::fs::write(temp.path().join("c.py"), "").unwrap();

        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let groups = file_set.group_by_language();

        assert_eq!(groups.get(&Language::Rust).map(|v| v.len()), Some(2));
        assert_eq!(groups.get(&Language::Python).map(|v| v.len()), Some(1));
    }

    #[test]
    fn test_file_set_relative_path() {
        let temp = tempfile::tempdir().unwrap();
        let subdir = temp.path().join("src");
        std::fs::create_dir(&subdir).unwrap();
        std::fs::write(subdir.join("main.rs"), "").unwrap();

        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let abs_path = subdir.join("main.rs").canonicalize().unwrap();
        let rel_path = file_set.relative_path(&abs_path);

        assert!(rel_path.to_string_lossy().contains("main.rs"));
    }

    #[test]
    fn test_file_set_relative_path_outside_root() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.rs"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();

        let outside_path = PathBuf::from("/tmp/other/file.rs");
        let rel_path = file_set.relative_path(&outside_path);
        assert_eq!(rel_path, outside_path);
    }

    #[test]
    fn test_file_set_from_path_with_config() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("main.rs"), "").unwrap();
        let config = Config::default();
        let file_set = FileSet::from_path(temp.path(), &config).unwrap();
        assert_eq!(file_set.len(), 1);
    }

    #[test]
    fn test_file_set_with_exclude_patterns() {
        let temp = tempfile::tempdir().unwrap();
        let src_dir = temp.path().join("src");
        let target_dir = temp.path().join("target");
        std::fs::create_dir(&src_dir).unwrap();
        std::fs::create_dir(&target_dir).unwrap();
        std::fs::write(src_dir.join("main.rs"), "").unwrap();
        std::fs::write(target_dir.join("generated.rs"), "").unwrap();

        let file_set =
            FileSet::from_path_with_patterns(temp.path(), vec!["**/target/**".to_string()], true)
                .unwrap();

        // Only src/main.rs should be included
        assert_eq!(file_set.len(), 1);
        let files: Vec<_> = file_set.iter().collect();
        assert!(files[0].to_string_lossy().contains("main.rs"));
    }

    #[test]
    fn test_file_set_default_excludes_common_generated_directories() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::create_dir_all(temp.path().join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(temp.path().join("dist")).unwrap();
        std::fs::create_dir_all(temp.path().join("coverage")).unwrap();
        std::fs::write(temp.path().join("src/app.ts"), "export const app = 1;").unwrap();
        std::fs::write(
            temp.path().join("node_modules/pkg/index.ts"),
            "export const dep = 1;",
        )
        .unwrap();
        std::fs::write(
            temp.path().join("dist/bundle.ts"),
            "export const built = 1;",
        )
        .unwrap();
        std::fs::write(
            temp.path().join("coverage/generated.ts"),
            "export const covered = 1;",
        )
        .unwrap();

        let file_set = FileSet::from_path_default(temp.path()).unwrap();

        assert_eq!(file_set.files(), &[PathBuf::from("src/app.ts")]);
    }

    #[test]
    fn test_filter_by_paths_keeps_known_changed_files() {
        let file_set = FileSet::from_files(
            PathBuf::from("/repo"),
            vec![
                PathBuf::from("src/main.rs"),
                PathBuf::from("src/lib.rs"),
                PathBuf::from("tests/main.rs"),
            ],
        );

        let filtered =
            file_set.filter_by_paths(&[PathBuf::from("src/main.rs"), PathBuf::from("README.md")]);

        assert_eq!(filtered.files(), &[PathBuf::from("src/main.rs")]);
    }

    #[test]
    fn test_file_set_clone() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.rs"), "").unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let cloned = file_set.clone();
        assert_eq!(cloned.len(), file_set.len());
        assert_eq!(cloned.root(), file_set.root());
    }

    #[test]
    fn test_file_set_debug() {
        let temp = tempfile::tempdir().unwrap();
        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let debug_str = format!("{:?}", file_set);
        assert!(debug_str.contains("FileSet"));
    }

    #[test]
    fn test_file_set_from_files() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("src/lib.rs"),
            PathBuf::from("tests/test.rs"),
        ];

        let file_set = FileSet::from_files(root.clone(), files.clone());

        assert_eq!(file_set.root(), &root);
        assert_eq!(file_set.len(), 3);
        assert!(file_set.files().contains(&PathBuf::from("src/main.rs")));
    }

    #[test]
    fn test_file_set_from_files_sorted() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("z.rs"),
            PathBuf::from("a.rs"),
            PathBuf::from("m.rs"),
        ];

        let file_set = FileSet::from_files(root, files);
        let sorted_files: Vec<_> = file_set.files().to_vec();

        assert_eq!(sorted_files[0], PathBuf::from("a.rs"));
        assert_eq!(sorted_files[1], PathBuf::from("m.rs"));
        assert_eq!(sorted_files[2], PathBuf::from("z.rs"));
    }

    #[test]
    fn test_file_set_from_tree_source() {
        use crate::core::TreeSource;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();

        // Initialize git repo
        Command::new("git")
            .args(["init"])
            .current_dir(temp.path())
            .output()
            .expect("failed to init");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(temp.path())
            .output()
            .expect("failed to config email");
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(temp.path())
            .output()
            .expect("failed to config name");

        // Create source files and non-source files
        std::fs::write(temp.path().join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(temp.path().join("lib.py"), "print('hello')").unwrap();
        std::fs::write(temp.path().join("README.md"), "# readme").unwrap();
        std::fs::write(temp.path().join("data.json"), "{}").unwrap();

        Command::new("git")
            .args(["add", "."])
            .current_dir(temp.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(temp.path())
            .output()
            .expect("failed to commit");
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(temp.path())
            .output()
            .expect("failed to get HEAD");
        let sha = String::from_utf8(output.stdout).unwrap().trim().to_string();

        let tree_source = TreeSource::new(temp.path(), &sha).unwrap();
        let config = Config::default();
        let file_set = FileSet::from_tree_source(&tree_source, &config).unwrap();

        // Should only include source files (rs, py), not md or json
        assert_eq!(file_set.len(), 2);
        assert!(file_set
            .files()
            .iter()
            .any(|f| f.to_string_lossy().contains("main.rs")));
        assert!(file_set
            .files()
            .iter()
            .any(|f| f.to_string_lossy().contains("lib.py")));
    }

    #[test]
    fn test_file_set_sorted() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("z.rs"), "").unwrap();
        std::fs::write(temp.path().join("a.rs"), "").unwrap();
        std::fs::write(temp.path().join("m.rs"), "").unwrap();

        let file_set = FileSet::from_path_default(temp.path()).unwrap();
        let files: Vec<_> = file_set.files().iter().collect();

        // Files should be sorted
        for i in 0..files.len() - 1 {
            assert!(files[i] < files[i + 1]);
        }
    }

    #[test]
    fn test_filter_by_glob_exact_filename() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("src/lib.rs"),
            PathBuf::from("src/error.rs"),
        ];

        let file_set = FileSet::from_files(root, files);
        let filtered = file_set.filter_by_glob("error.rs").unwrap();

        assert_eq!(filtered.len(), 1);
        assert!(filtered.files()[0].to_string_lossy().contains("error.rs"));
    }

    #[test]
    fn test_filter_by_glob_pattern() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("src/lib.rs"),
            PathBuf::from("tests/test.rs"),
        ];

        let file_set = FileSet::from_files(root, files);
        let filtered = file_set.filter_by_glob("**/src/*.rs").unwrap();

        assert_eq!(filtered.len(), 2);
    }

    #[test]
    fn test_filter_by_glob_wildcard() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("src/main.go"),
            PathBuf::from("src/main.py"),
        ];

        let file_set = FileSet::from_files(root, files);
        let filtered = file_set.filter_by_glob("*.rs").unwrap();

        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn test_a_pattern_that_is_not_a_glob_is_an_error() {
        let files = vec![PathBuf::from("src/main.rs")];
        let file_set = FileSet::from_files(PathBuf::from("/project"), files);
        for (flag, result) in [
            ("--glob", file_set.filter_by_glob("[invalid")),
            ("--exclude", file_set.exclude_by_glob("[invalid")),
        ] {
            let error = result.unwrap_err();
            assert!(matches!(error, Error::InvalidArgument(_)));
            assert!(
                error.to_string().contains(&format!("`{flag} [invalid`")),
                "{error}"
            );
        }

        let temp = tempfile::tempdir().unwrap();
        let patterns = vec!["target/**".to_string(), "src/{a,b".to_string()];
        let error = FileSet::from_path_with_patterns(temp.path(), patterns, false).unwrap_err();
        assert!(matches!(error, Error::Config(_)));
        assert!(error.to_string().contains("exclude: `src/{a,b`"), "{error}");
    }

    #[test]
    fn test_exclude_by_glob_pattern() {
        let root = PathBuf::from("/project");
        let files = vec![
            PathBuf::from("src/main.rs"),
            PathBuf::from("src/lib.rs"),
            PathBuf::from("tests/test.rs"),
        ];

        let file_set = FileSet::from_files(root, files);
        let filtered = file_set.exclude_by_glob("**/tests/*.rs").unwrap();

        assert_eq!(filtered.len(), 2);
        assert!(!filtered
            .files()
            .iter()
            .any(|f| f.to_string_lossy().contains("test.rs")));
    }

    #[test]
    fn test_exclude_patterns_relative_paths() {
        // Exclude patterns like "tests/**" should work even though the walker
        // produces absolute paths.
        let temp = tempfile::tempdir().unwrap();
        let src_dir = temp.path().join("src");
        let tests_dir = temp.path().join("tests");
        let benches_dir = temp.path().join("benches");
        std::fs::create_dir(&src_dir).unwrap();
        std::fs::create_dir(&tests_dir).unwrap();
        std::fs::create_dir(&benches_dir).unwrap();
        std::fs::write(src_dir.join("lib.rs"), "").unwrap();
        std::fs::write(tests_dir.join("integration.rs"), "").unwrap();
        std::fs::write(benches_dir.join("bench.rs"), "").unwrap();

        let file_set = FileSet::from_path_with_patterns(
            temp.path(),
            vec!["tests/**".to_string(), "benches/**".to_string()],
            true,
        )
        .unwrap();

        assert_eq!(file_set.len(), 1, "only src/lib.rs should be included");
        assert!(file_set.files()[0].to_string_lossy().contains("lib.rs"));
    }

    #[test]
    fn test_exclude_by_glob_filename() {
        let root = PathBuf::from("/project");
        let files = vec![PathBuf::from("src/main.rs"), PathBuf::from("src/lib.rs")];

        let file_set = FileSet::from_files(root, files);
        let filtered = file_set.exclude_by_glob("main.rs").unwrap();

        assert_eq!(filtered.len(), 1);
        assert!(filtered.files()[0].to_string_lossy().contains("lib.rs"));
    }

    #[test]
    fn test_file_set_stores_relative_paths() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("main.rs"), "fn main() {}").unwrap();

        let file_set = FileSet::from_path(temp.path(), &Config::default()).unwrap();

        for path in file_set.files() {
            assert!(
                path.is_relative(),
                "Expected relative path, got: {}",
                path.display()
            );
        }
        assert!(file_set
            .files()
            .iter()
            .any(|p| p == Path::new("src/main.rs")));
    }

    #[test]
    fn test_is_built_asset() {
        // Minified JS
        assert!(is_built_asset(Path::new("lodash.min.js")));
        assert!(is_built_asset(Path::new("vendor.min.mjs")));
        assert!(is_built_asset(Path::new("app.min.cjs")));
        assert!(is_built_asset(Path::new("react.min.jsx")));
        assert!(is_built_asset(Path::new("utils.min.ts")));
        assert!(is_built_asset(Path::new("utils.min.tsx")));
        assert!(is_built_asset(Path::new("utils.min.mts")));
        assert!(is_built_asset(Path::new("utils.min.cts")));

        // Bundled JS
        assert!(is_built_asset(Path::new("vendor.bundle.js")));
        assert!(is_built_asset(Path::new("app.bundle.mjs")));
        assert!(is_built_asset(Path::new("main.bundle.cjs")));

        // Webpack chunks
        assert!(is_built_asset(Path::new("0.chunk.js")));
        assert!(is_built_asset(Path::new("main.chunk.mjs")));

        // Paths with directories
        assert!(is_built_asset(Path::new("dist/vendor.min.js")));
        assert!(is_built_asset(Path::new("public/js/app.bundle.js")));

        // Not built assets
        assert!(!is_built_asset(Path::new("main.js")));
        assert!(!is_built_asset(Path::new("utils.ts")));
        assert!(!is_built_asset(Path::new("app.tsx")));
        assert!(!is_built_asset(Path::new("index.mjs")));
        assert!(!is_built_asset(Path::new("lib.rs")));
        assert!(!is_built_asset(Path::new("main.go")));
        assert!(!is_built_asset(Path::new("script.py")));
        assert!(!is_built_asset(Path::new("README.md")));

        // .min in non-JS/TS files should not match
        assert!(!is_built_asset(Path::new("something.min.css")));
        assert!(!is_built_asset(Path::new("data.min.json")));
    }

    #[test]
    fn test_is_built_asset_with_hyphen_or_underscore_suffix() {
        assert!(is_built_asset(Path::new("swagger-ui-bundle.js")));
        assert!(is_built_asset(Path::new("jquery-min.js")));
        assert!(is_built_asset(Path::new("vendor_bundle.js")));
        assert!(is_built_asset(Path::new("app_min.mjs")));
        assert!(!is_built_asset(Path::new("bundle.js")));
        assert!(!is_built_asset(Path::new("admin.js")));
        assert!(!is_built_asset(Path::new("swagger-ui-bundle.py")));
    }

    #[test]
    fn test_is_default_ignored_path_next_build_output() {
        assert!(is_default_ignored_path(Path::new(
            "proxy/out/_next/static/chunks/0-i21ejarohtj.js"
        )));
        assert!(is_default_ignored_path(Path::new("_next/app.js")));
        assert!(!is_default_ignored_path(Path::new("src/next/app.js")));
    }

    #[test]
    fn test_file_set_excludes_next_build_output_and_hyphen_bundles() {
        let temp = tempfile::tempdir().unwrap();
        let chunks = temp.path().join("out/_next/static/chunks");
        std::fs::create_dir_all(&chunks).unwrap();
        std::fs::write(chunks.join("00dfa0iob1t3d.js"), "").unwrap();
        std::fs::write(temp.path().join("swagger-ui-bundle.js"), "").unwrap();
        std::fs::write(temp.path().join("app.js"), "").unwrap();

        let file_set = FileSet::from_path_with_patterns(temp.path(), Vec::new(), true).unwrap();
        assert_eq!(file_set.files(), [PathBuf::from("app.js")]);

        let file_set = FileSet::from_path_with_patterns(temp.path(), Vec::new(), false).unwrap();
        assert_eq!(file_set.len(), 3);
    }

    #[test]
    fn test_file_set_excludes_built_assets() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("app.js"), "").unwrap();
        std::fs::write(temp.path().join("lodash.min.js"), "").unwrap();
        std::fs::write(temp.path().join("vendor.bundle.js"), "").unwrap();
        std::fs::write(temp.path().join("0.chunk.js"), "").unwrap();

        let file_set = FileSet::from_path_with_patterns(temp.path(), Vec::new(), true).unwrap();
        assert_eq!(file_set.len(), 1);
        assert!(file_set.files()[0].to_string_lossy().contains("app.js"));
    }

    #[test]
    fn test_file_set_includes_built_assets_when_disabled() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("app.js"), "").unwrap();
        std::fs::write(temp.path().join("lodash.min.js"), "").unwrap();
        std::fs::write(temp.path().join("vendor.bundle.js"), "").unwrap();

        let file_set = FileSet::from_path_with_patterns(temp.path(), Vec::new(), false).unwrap();
        assert_eq!(file_set.len(), 3);
    }

    #[test]
    fn test_file_set_tree_source_excludes_built_assets() {
        use crate::core::TreeSource;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();

        Command::new("git")
            .args(["init"])
            .current_dir(temp.path())
            .output()
            .expect("failed to init");
        Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(temp.path())
            .output()
            .expect("failed to config email");
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(temp.path())
            .output()
            .expect("failed to config name");

        std::fs::write(temp.path().join("app.js"), "function app() {}").unwrap();
        std::fs::write(temp.path().join("lodash.min.js"), "minified code").unwrap();
        std::fs::write(temp.path().join("vendor.bundle.js"), "bundled code").unwrap();

        Command::new("git")
            .args(["add", "-f", "."])
            .current_dir(temp.path())
            .output()
            .expect("failed to add");
        Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(temp.path())
            .output()
            .expect("failed to commit");
        let output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(temp.path())
            .output()
            .expect("failed to get HEAD");
        let sha = String::from_utf8(output.stdout).unwrap().trim().to_string();

        let tree_source = TreeSource::new(temp.path(), &sha).unwrap();

        // With include_generated false (default)
        let config = Config::default();
        let file_set = FileSet::from_tree_source(&tree_source, &config).unwrap();
        assert_eq!(file_set.len(), 1);
        assert!(file_set.files()[0].to_string_lossy().contains("app.js"));

        // With include_generated true
        let config_disabled = Config {
            include_generated: true,
            ..Config::default()
        };
        let file_set = FileSet::from_tree_source(&tree_source, &config_disabled).unwrap();
        assert_eq!(file_set.len(), 3);
    }

    #[test]
    fn test_tree_source_and_walk_give_the_same_file_set() {
        use crate::core::TreeSource;
        use std::process::Command;

        let temp = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .unwrap();
            assert!(output.status.success(), "git {args:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        run(&["init"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        let paths = [
            "app.js",
            "src/lib.rs",
            "node_modules/dep/index.js",
            "out/_next/static/chunks/00dfa0iob1t3d.js",
            "swagger-ui-bundle.js",
            "vendor/lib.go",
            "dist/main.js",
            ".hidden/tool.js",
        ];
        for path in paths {
            let full = temp.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, "x").unwrap();
        }
        run(&["add", "-f", "."]);
        run(&["commit", "-m", "init"]);
        let sha = run(&["rev-parse", "HEAD"]).trim().to_string();
        let tree_source = TreeSource::new(temp.path(), &sha).unwrap();

        let config = Config::default();
        let from_tree = FileSet::from_tree_source(&tree_source, &config).unwrap();
        let from_walk = FileSet::from_path(temp.path(), &config).unwrap();
        assert_eq!(from_tree.files(), from_walk.files());

        // The walk can also obey a global ignore file of the host, so only the
        // tree is compared when the switch is off.
        let config = Config {
            include_generated: true,
            ..Config::default()
        };
        let from_tree = FileSet::from_tree_source(&tree_source, &config).unwrap();
        assert_eq!(from_tree.len(), 7);
    }
}
