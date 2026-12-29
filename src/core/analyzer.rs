//! Analyzer trait and common types.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::Serialize;

use super::not_analyzed::ReadLog;
use super::{ContentSource, FileSet, NotAnalyzed, Result, Selection};
use crate::config::Config;
use crate::git::{Commit, GitLogData, GitRepo};
use crate::index::build::CodeIndex;

/// Keeps the rows of a result that are for the selected files, and calculates
/// the numbers of the rows again.
pub type RowFilter<Output> = fn(&mut Output, &Selection);

/// Trait implemented by all analyzers.
pub trait Analyzer: Send + Sync {
    /// The result type produced by this analyzer.
    type Output: Serialize + Send;

    /// Unique identifier for this analyzer.
    fn name(&self) -> &'static str;

    /// Human-readable description.
    fn description(&self) -> &'static str;

    /// Run analysis and return results.
    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output>;

    /// How the file filters of a command apply, see [`AnalysisContext::run`].
    ///
    /// `None`: the result for a file comes from that file alone, thus the
    /// analyzer reads only the selected files. An analyzer whose result for a
    /// file depends on the other files gives a row filter. Then
    /// `analyze` reads all the files and gives all the rows.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        None
    }

    /// Whether this analyzer requires git history.
    fn requires_git(&self) -> bool {
        false
    }

    /// Configure the analyzer from config.
    fn configure(&mut self, _config: &Config) -> Result<()> {
        Ok(())
    }
}

/// Context shared by all analyzers during analysis.
pub struct AnalysisContext<'a> {
    /// Root directory being analyzed.
    pub root: &'a Path,
    /// Set of files to analyze.
    pub files: &'a FileSet,
    /// Git repository path. An analyzer that needs git gives an error without it.
    pub git_path: Option<&'a Path>,
    /// Configuration.
    pub config: &'a Config,
    /// Progress callback.
    pub on_progress: Option<Box<dyn Fn(usize, usize) + Send + Sync + 'a>>,
    /// Optional content source for reading files (e.g., from git tree).
    pub content_source: Option<Arc<dyn ContentSource>>,
    /// The files that the filters of the command select. `files` has all the
    /// files. Only `run` reads it, and an analyzer with a limit of its own.
    selection: Option<Selection>,
    /// True when nobody waits for the result.
    cancelled: Arc<AtomicBool>,
    git_log_data: Arc<OnceLock<std::result::Result<Arc<GitLogData>, String>>>,
    code_index: Arc<OnceLock<Arc<CodeIndex>>>,
    /// What the analyzers found when they read the files.
    reads: Arc<ReadLog>,
}

impl<'a> AnalysisContext<'a> {
    /// Create a new analysis context.
    pub fn new(files: &'a FileSet, config: &'a Config, root: Option<&'a Path>) -> Self {
        Self {
            root: root.unwrap_or_else(|| files.root()),
            files,
            git_path: None,
            config,
            on_progress: None,
            content_source: None,
            selection: None,
            cancelled: Arc::default(),
            git_log_data: Arc::default(),
            code_index: Arc::default(),
            reads: Arc::default(),
        }
    }

    /// Apply the file filters of a command to each analyzer that `run` starts.
    pub fn with_selection(mut self, selection: Option<Selection>) -> Self {
        self.selection = selection;
        self
    }

    /// The files that the filters of the command select. `None` selects all.
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }

    /// Runs an analyzer for the selected files. An analyzer that reads each
    /// file alone gets only the selected files. Each other analyzer gets all
    /// the files, and the filters then select the rows of its result.
    pub fn run<A: Analyzer>(&self, analyzer: &A) -> Result<A::Output> {
        let Some(selection) = &self.selection else {
            return analyzer.analyze(self);
        };
        if let Some(select) = analyzer.row_filter() {
            let mut output = analyzer.analyze(self)?;
            select(&mut output, selection);
            return Ok(output);
        }
        let files = self.files.select(selection);
        let context = AnalysisContext {
            root: self.root,
            files: &files,
            git_path: self.git_path,
            config: self.config,
            on_progress: Some(Box::new(|current, total| {
                self.report_progress(current, total);
            })),
            content_source: self.content_source.clone(),
            selection: None,
            cancelled: Arc::clone(&self.cancelled),
            git_log_data: Arc::clone(&self.git_log_data),
            code_index: Arc::default(),
            reads: Arc::clone(&self.reads),
        };
        analyzer.analyze(&context)
    }

    /// A context for one section of a report with many analyzers. It has the
    /// index and the history of this context, and a `not_analyzed` of its own.
    pub fn section(&self) -> AnalysisContext<'a> {
        AnalysisContext {
            root: self.root,
            files: self.files,
            git_path: self.git_path,
            config: self.config,
            on_progress: None,
            content_source: self.content_source.clone(),
            selection: self.selection.clone(),
            cancelled: Arc::clone(&self.cancelled),
            git_log_data: Arc::clone(&self.git_log_data),
            code_index: Arc::clone(&self.code_index),
            reads: Arc::default(),
        }
    }

    /// Adds the `not_analyzed` of an other context, whose results this context
    /// uses.
    pub fn absorb(&self, other: &AnalysisContext<'_>) {
        self.reads.absorb(&other.reads);
    }

    /// Tells the context that an analyzer has the tree of a file. A tree with
    /// a syntax error makes the file a part of `not_analyzed`.
    pub(crate) fn note_tree(&self, file: &Path, parsed: &crate::parser::ParseResult) {
        if parsed.root_node().has_error() {
            self.note_syntax_error(file);
        }
    }

    /// Tells the context that the tree of a file has a syntax error.
    pub(crate) fn note_syntax_error(&self, file: &Path) {
        self.reads.syntax_error(file);
    }

    /// Tells the context that an analyzer did not read a file, because the
    /// file is over the size limit.
    pub(crate) fn note_over_size_limit(&self, file: &Path) {
        self.reads.over_size_limit(file);
    }

    /// The files of the scope that the analyzers of this context did not read,
    /// or read with a syntax error. Call it after the analysis.
    pub fn not_analyzed(&self) -> NotAnalyzed {
        self.reads.block(self.files, self.selection.as_ref())
    }

    /// Return the index of the symbols, the imports, and the calls of the
    /// files. The context builds it one time, and each analyzer uses the same
    /// index. The content of each file and the manifest files come from the
    /// content source, thus an index of a commit reads only that commit.
    pub fn code_index(&self) -> Result<Arc<CodeIndex>> {
        let index = self.code_index.get_or_init(|| {
            let files: Vec<PathBuf> = self.files.index_files();
            let read = |path: &Path| self.read_file(path);
            let list = |directory: &Path| self.list_directory(directory);
            Arc::new(CodeIndex::build(self.root, &files, &read, &list))
        });
        for file in index.files.iter().filter(|file| file.syntax_error) {
            self.reads.syntax_error(Path::new(&file.file));
        }
        self.reads.components();
        Ok(Arc::clone(index))
    }

    /// The shared index, when an analyzer of this context built it. A caller
    /// that only wants facts that the index has can thus avoid a build.
    pub fn code_index_if_built(&self) -> Option<Arc<CodeIndex>> {
        self.code_index.get().map(Arc::clone)
    }

    /// The files of one directory, from the content source if available,
    /// otherwise from the filesystem. A path has the form of `directory`.
    fn list_directory(&self, directory: &Path) -> Vec<PathBuf> {
        if let Some(source) = &self.content_source {
            return source.list_directory(directory).unwrap_or_default();
        }
        let Ok(entries) = std::fs::read_dir(self.root.join(directory)) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_dir()))
            .map(|entry| directory.join(entry.file_name()))
            .collect();
        files.sort();
        files
    }

    /// Add git repository path to context.
    pub fn with_git_path(mut self, git_path: &'a Path) -> Self {
        self.git_path = Some(git_path);
        self
    }

    /// Add a content source for reading files.
    pub fn with_content_source(mut self, source: Arc<dyn ContentSource>) -> Self {
        self.content_source = Some(source);
        self
    }

    /// Open the git repository of the analyzed directory, if the context has a
    /// repository. Its paths are relative to the analyzed directory.
    pub fn open_git(&self) -> Result<Option<GitRepo>> {
        self.git_path.map(|_| GitRepo::open(self.root)).transpose()
    }

    /// Return the lazily loaded history shared by every analyzer in this context.
    /// It is the history of the analyzed directory, with paths relative to it.
    pub fn git_log_data(&self) -> Result<Arc<GitLogData>> {
        let result = self.git_log_data.get_or_init(|| {
            GitLogData::load(self.root)
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        result
            .as_ref()
            .map(Arc::clone)
            .map_err(|error| super::Error::git(error.clone()))
    }

    /// Describe the churn window an analyzer used, so an empty one is
    /// visible in the output rather than silently indistinguishable from a
    /// clean repository.
    pub fn churn_window(
        &self,
        days: u32,
        commits_matched: usize,
    ) -> Option<crate::git::ChurnWindow> {
        let data = self.git_log_data().ok()?;
        Some(crate::git::ChurnWindow::new(
            days,
            data.anchor(),
            commits_matched,
            data.history_complete(),
        ))
    }

    /// Query the shared numstat history with the same window and limit as git log.
    pub fn git_log_with_stats(
        &self,
        since: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<Commit>> {
        self.git_log_data()?.query(since, limit)
    }

    /// Set the flag that stops the analysis. After the caller sets it to true,
    /// each read of a file fails. The analysis then ends soon, and its result
    /// has no value.
    pub fn with_cancellation(mut self, cancelled: Arc<AtomicBool>) -> Self {
        self.cancelled = cancelled;
        self
    }

    /// Read file contents using the content source if available, otherwise from filesystem.
    pub fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(super::Error::analysis("The analysis is cancelled."));
        }
        if let Some(ref source) = self.content_source {
            source.read(path)
        } else {
            let full_path = self.root.join(path);
            std::fs::read(&full_path).map_err(super::Error::Io)
        }
    }

    /// Add progress callback.
    pub fn with_progress<F>(mut self, f: F) -> Self
    where
        F: Fn(usize, usize) + Send + Sync + 'a,
    {
        self.on_progress = Some(Box::new(f));
        self
    }

    /// Report progress if callback is set.
    pub fn report_progress(&self, current: usize, total: usize) {
        if let Some(ref f) = self.on_progress {
            f(current, total);
        }
    }
}

/// Type-erased analysis result container.
#[derive(Debug)]
pub struct AnalysisResult {
    /// Name of the analyzer that produced this result.
    pub analyzer: &'static str,
    /// Serialized result data (JSON).
    pub data: serde_json::Value,
    /// Quick summary statistics.
    pub summary: Summary,
}

impl AnalysisResult {
    /// Create a new analysis result.
    pub fn new<T: Serialize>(analyzer: &'static str, data: &T, summary: Summary) -> Result<Self> {
        Ok(Self {
            analyzer,
            data: serde_json::to_value(data)?,
            summary,
        })
    }
}

/// Quick summary statistics for display.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    /// Number of files analyzed.
    pub files_analyzed: usize,
    /// Number of issues found.
    pub issues_found: usize,
    /// Analysis duration.
    #[serde(with = "duration_serde")]
    pub duration: Duration,
}

impl Summary {
    /// Create a new summary.
    pub fn new(files_analyzed: usize, issues_found: usize, duration: Duration) -> Self {
        Self {
            files_analyzed,
            issues_found,
            duration,
        }
    }
}

mod duration_serde {
    use std::time::Duration;

    use serde::{self, Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_f64(duration.as_secs_f64())
    }

    #[allow(dead_code)]
    pub fn deserialize<'de, D>(deserializer: D) -> Result<Duration, D::Error>
    where
        D: Deserializer<'de>,
    {
        let secs = f64::deserialize(deserializer)?;
        Ok(Duration::from_secs_f64(secs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A content source that has two Ruby files and one gem specification.
    /// No file is on the disk.
    struct Memory;

    const MEMORY: &[(&str, &str)] = &[
        (
            "shop.gemspec",
            "Gem::Specification.new do |spec|\n  spec.require_paths = [\"src\"]\nend\n",
        ),
        ("src/shop/util.rb", "def helper\nend\n"),
        (
            "bin/run.rb",
            "require 'shop/util'\n\ndef run\n  helper()\nend\n",
        ),
    ];

    impl ContentSource for Memory {
        fn read(&self, path: &Path) -> Result<Vec<u8>> {
            MEMORY
                .iter()
                .find(|(name, _)| Path::new(name) == path)
                .map(|(_, text)| text.as_bytes().to_vec())
                .ok_or_else(|| crate::core::Error::git("no such file".to_string()))
        }

        fn list_directory(&self, directory: &Path) -> Result<Vec<std::path::PathBuf>> {
            Ok(MEMORY
                .iter()
                .map(|(name, _)| std::path::PathBuf::from(name))
                .filter(|path| path.parent() == Some(directory))
                .collect())
        }
    }

    #[test]
    fn test_code_index_reads_through_the_content_source_one_time() {
        let files = FileSet::from_files(
            std::path::PathBuf::from("."),
            vec!["bin/run.rb".into(), "src/shop/util.rb".into()],
        );
        let config = Config::default();
        let ctx = AnalysisContext::new(&files, &config, None).with_content_source(Arc::new(Memory));

        let index = ctx.code_index().unwrap();
        let again = ctx.code_index().unwrap();

        assert!(Arc::ptr_eq(&index, &again));
        let paths: Vec<&str> = index.files.iter().map(|file| file.file.as_str()).collect();
        assert_eq!(paths, ["bin/run.rb", "src/shop/util.rb"]);
        // The manifest gives the load root `src`, thus the call has its edge.
        let call = &index.files[0].references[1];
        assert_eq!(call.name, "helper");
        assert_eq!(call.resolution.candidates, ["src/shop/util.rb#helper"]);
    }

    #[test]
    fn test_summary_new() {
        let summary = Summary::new(10, 5, Duration::from_millis(100));
        assert_eq!(summary.files_analyzed, 10);
        assert_eq!(summary.issues_found, 5);
        assert_eq!(summary.duration, Duration::from_millis(100));
    }

    #[test]
    fn test_summary_default() {
        let summary = Summary::default();
        assert_eq!(summary.files_analyzed, 0);
        assert_eq!(summary.issues_found, 0);
        assert_eq!(summary.duration, Duration::ZERO);
    }

    #[test]
    fn test_summary_serialization() {
        let summary = Summary::new(10, 5, Duration::from_secs(1));
        let json = serde_json::to_string(&summary).unwrap();
        assert!(json.contains("\"files_analyzed\":10"));
        assert!(json.contains("\"issues_found\":5"));
        assert!(json.contains("\"duration\":1.0"));
    }

    #[test]
    fn test_analysis_context_new() {
        let temp_dir = TempDir::new().unwrap();
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}").unwrap();
        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()));
        assert_eq!(ctx.root, temp_dir.path());
        assert!(ctx.git_path.is_none());
    }

    #[test]
    fn test_analysis_context_with_git_path() {
        let temp_dir = TempDir::new().unwrap();
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}").unwrap();
        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()))
            .with_git_path(temp_dir.path());
        assert_eq!(ctx.git_path, Some(temp_dir.path()));
    }

    #[test]
    fn test_analysis_context_open_git_no_path() {
        let temp_dir = TempDir::new().unwrap();
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}").unwrap();
        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()));
        let result = ctx.open_git().unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_analysis_context_reuses_git_log_data() {
        let temp_dir = TempDir::new().unwrap();
        for args in [
            &["init"][..],
            &["config", "user.email", "test@example.com"],
            &["config", "user.name", "Test User"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(temp_dir.path())
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}\n").unwrap();
        for args in [&["add", "."][..], &["commit", "-m", "initial"]] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(temp_dir.path())
                .status()
                .unwrap()
                .success());
        }

        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()))
            .with_git_path(temp_dir.path());

        let first = ctx.git_log_data().unwrap();
        let second = ctx.git_log_data().unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        let cached = first.query(Some("30 days"), None).unwrap();
        let direct = GitRepo::open(temp_dir.path())
            .unwrap()
            .log_with_stats(Some("30 days"), None)
            .unwrap();
        assert_eq!(
            serde_json::to_value(cached).unwrap(),
            serde_json::to_value(direct).unwrap()
        );
    }

    #[test]
    fn test_analysis_context_report_progress_no_callback() {
        let temp_dir = TempDir::new().unwrap();
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}").unwrap();
        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()));
        // Should not panic
        ctx.report_progress(5, 10);
    }

    #[test]
    fn test_analysis_context_with_progress() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let temp_dir = TempDir::new().unwrap();
        std::fs::write(temp_dir.path().join("test.rs"), "fn main() {}").unwrap();
        let config = Config::default();
        let files = FileSet::from_path(temp_dir.path(), &config).unwrap();

        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = counter.clone();

        let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path())).with_progress(
            move |current, _total| {
                counter_clone.store(current, Ordering::SeqCst);
            },
        );

        ctx.report_progress(42, 100);
        assert_eq!(counter.load(Ordering::SeqCst), 42);
    }

    #[test]
    fn test_analysis_result_new() {
        #[derive(serde::Serialize)]
        struct TestData {
            value: i32,
        }
        let data = TestData { value: 42 };
        let summary = Summary::new(1, 0, Duration::ZERO);
        let result = AnalysisResult::new("test", &data, summary).unwrap();
        assert_eq!(result.analyzer, "test");
        assert_eq!(result.data["value"], 42);
    }
}
