//! The files that a command reads, and the context that an analyzer gets.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::cli::AnalyzerArgs;
use crate::config::Config;
use crate::core::{AnalysisContext, ContentSource, FileSet, Result, Selection, TreeSource};

/// The options that select files, and the page of the result.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub glob: Option<String>,
    pub exclude: Vec<String>,
    pub changed_since: Option<String>,
    pub top: Option<usize>,
    pub offset: Option<usize>,
    /// Read the files of this commit and not the working tree.
    pub git_ref: Option<String>,
    /// Do not list the rows that are test code.
    pub exclude_tests: bool,
}

impl Scope {
    /// The scope that reads the files of `git_ref`, if a reference is present.
    pub fn with_ref(mut self, git_ref: Option<&str>) -> Self {
        self.git_ref = git_ref.map(str::to_string);
        self
    }

    /// The filters of the scope. `None` when the scope has no filter.
    fn selection(&self, path: &Path) -> Result<Option<Selection>> {
        if self.changed_since.is_none() && self.glob.is_none() && self.exclude.is_empty() {
            return Ok(None);
        }
        let mut selection = Selection::default();
        if let Some(base) = &self.changed_since {
            let changed = changed_files_between(path, base, self.git_ref.as_deref())?;
            selection = selection.with_paths(changed);
        }
        if let Some(glob) = &self.glob {
            selection = selection.with_glob(glob)?;
        }
        for exclude in &self.exclude {
            selection = selection.with_exclude(exclude)?;
        }
        Ok(Some(selection))
    }

    /// The filters as the user writes them.
    fn filters(&self) -> String {
        let changed = self
            .changed_since
            .iter()
            .map(|base| ("changed-since", base));
        let glob = self.glob.iter().map(|glob| ("glob", glob));
        let exclude = self.exclude.iter().map(|exclude| ("exclude", exclude));
        changed
            .chain(glob)
            .chain(exclude)
            .map(|(flag, value)| format!("`--{flag} {value}`"))
            .collect::<Vec<_>>()
            .join(" and ")
    }
}

impl From<&AnalyzerArgs> for Scope {
    fn from(args: &AnalyzerArgs) -> Self {
        Self {
            glob: args.glob.clone(),
            exclude: args.exclude.clone(),
            changed_since: args.changed_since.clone(),
            top: args.pagination.top,
            offset: args.pagination.offset,
            git_ref: None,
            exclude_tests: args.exclude_tests,
        }
    }
}

/// Build an `AnalysisContext` for the given path, including repository root
/// discovery.
pub fn build_context<'a>(
    path: &'a PathBuf,
    file_set: &'a FileSet,
    config: &'a Config,
) -> AnalysisContext<'a> {
    build_context_from(path, file_set, config, None)
}

/// Like `build_context`, with the source that gives the content of the files.
/// A source of `None` reads the working tree.
pub fn build_context_from<'a>(
    path: &'a PathBuf,
    file_set: &'a FileSet,
    config: &'a Config,
    source: Option<Arc<dyn ContentSource>>,
) -> AnalysisContext<'a> {
    let mut ctx = AnalysisContext::new(file_set, config, Some(path));
    if let Some(source) = source {
        ctx = ctx.with_content_source(source);
    }
    if let Ok(repo) = crate::git::GitRepo::open(path) {
        let root = repo.root().to_path_buf();
        ctx = ctx.with_git_path(Box::leak(Box::new(root)));
    }
    ctx
}

pub fn filtered_file_set(
    path: &PathBuf,
    config: &Config,
    args: Option<&AnalyzerArgs>,
) -> Result<FileSet> {
    match args {
        Some(args) => scoped_file_set(path, config, &Scope::from(args)),
        None => FileSet::from_path(path, config),
    }
}

/// The files of the working tree that a scope selects.
pub fn scoped_file_set(path: &PathBuf, config: &Config, scope: &Scope) -> Result<FileSet> {
    Ok(index_scope(path, config, scope, None)?.0)
}

pub fn changed_files_since(path: &Path, base: &str) -> Result<Vec<PathBuf>> {
    changed_files_between(path, base, None)
}

/// The files that changed between `base` and `target`. Without a target, the
/// files that changed between `base` and the working tree. The paths are from
/// the directory `path`, as the paths of a `FileSet` are, and only the files in
/// that directory count.
pub fn changed_files_between(
    path: &Path,
    base: &str,
    target: Option<&str>,
) -> Result<Vec<PathBuf>> {
    crate::git::changed_files(path, base, target)
}

/// The files that a command reads.
pub struct Inputs {
    /// All the files of the repository, without the files that the
    /// configuration excludes.
    pub files: FileSet,
    /// The filters of the scope. `None` when the scope has no filter.
    pub selection: Option<Selection>,
    /// The source of the content. `None` reads the working tree.
    pub source: Option<Arc<dyn ContentSource>>,
}

impl Inputs {
    /// The files that the scope selects.
    pub fn selected(&self) -> FileSet {
        match &self.selection {
            Some(selection) => self.files.select(selection),
            None => self.files.clone(),
        }
    }

    /// The context of the files. `AnalysisContext::run` applies the filters
    /// of the scope to the analyzer.
    pub fn context<'a>(&'a self, path: &'a PathBuf, config: &'a Config) -> AnalysisContext<'a> {
        build_context_from(path, &self.files, config, self.source.clone())
            .with_selection(self.selection.clone())
    }
}

/// All the files and the filters of a scope. With a reference in the scope,
/// the files and their content come from that commit.
///
/// Filters that select no file give a note on stderr, because the empty report
/// then tells nothing about the code.
pub fn inputs(path: &PathBuf, config: &Config, scope: &Scope) -> Result<Inputs> {
    let (files, source): (FileSet, Option<Arc<dyn ContentSource>>) = match &scope.git_ref {
        Some(reference) => {
            let tree = TreeSource::new(path, reference)?;
            let files = FileSet::from_tree_source(&tree, config)?;
            (files, Some(Arc::new(tree)))
        }
        None => (FileSet::from_path(path, config)?, None),
    };
    let selection = scope.selection(path)?;
    if let Some(selection) = &selection {
        if !files.has_selected(selection) {
            eprintln!("Note: no source file agrees with {}.", scope.filters());
        }
    }
    Ok(Inputs {
        files,
        selection,
        source,
    })
}

/// The files that a scope selects and the source of their content. With a
/// reference in the scope, both come from that commit.
pub fn scoped_inputs(
    path: &PathBuf,
    config: &Config,
    scope: &Scope,
) -> Result<(FileSet, Option<Arc<dyn ContentSource>>)> {
    let inputs = inputs(path, config, scope)?;
    Ok((inputs.selected(), inputs.source))
}

/// Like `scoped_inputs`, with the reference as an argument.
pub fn index_scope(
    path: &PathBuf,
    config: &Config,
    scope: &Scope,
    git_ref: Option<&str>,
) -> Result<(FileSet, Option<Arc<dyn ContentSource>>)> {
    scoped_inputs(path, config, &scope.clone().with_ref(git_ref))
}

/// Write the report as pretty JSON to a file, if a path is present.
pub fn write_report_file(output: Option<&Path>, report: &serde_json::Value) -> Result<()> {
    if let Some(path) = output {
        std::fs::write(path, format!("{}\n", serde_json::to_string_pretty(report)?))?;
    }
    Ok(())
}
