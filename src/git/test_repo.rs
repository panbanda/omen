//! A temporary git repository with fixed dates, for tests.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};

use crate::analyzers;
use crate::config::Config;
use crate::core::{AnalysisContext, Analyzer, FileSet};

pub struct TestRepo {
    dir: tempfile::TempDir,
    days: AtomicI64,
}

impl TestRepo {
    /// A repository without commits. The author is `Alice`.
    pub fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
            days: AtomicI64::new(0),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.author("Alice", "alice@example.com");
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn author(&self, name: &str, email: &str) {
        self.git(&["config", "user.name", name]);
        self.git(&["config", "user.email", email]);
    }

    /// Runs git and gives its output. The date is one day later in each call
    /// of `commit`.
    pub fn git(&self, args: &[&str]) -> String {
        let date = 1_704_067_200 + self.days.load(Ordering::Relaxed) * 86_400;
        self.git_at(args, date, date)
    }

    /// Runs git with an author date and a committer date, in seconds.
    fn git_at(&self, args: &[&str], author: i64, committer: i64) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.path())
            .env("GIT_AUTHOR_DATE", format!("@{author} +0000"))
            .env("GIT_COMMITTER_DATE", format!("@{committer} +0000"))
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub fn write(&self, file: &str, text: &str) -> &Self {
        let path = self.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self
    }

    /// Commits each change of the working tree, and gives the hash.
    pub fn commit(&self, message: &str) -> String {
        self.days.fetch_add(1, Ordering::Relaxed);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Commits each change of the working tree with the given dates, in seconds.
    pub fn commit_at(&self, message: &str, author: i64, committer: i64) -> String {
        self.git(&["add", "-A"]);
        self.git_at(&["commit", "-q", "-m", message], author, committer);
        self.git(&["rev-parse", "HEAD"])
    }

    /// Runs an analyzer on a directory of the repository, as a command does
    /// with `-p`, and gives its JSON.
    pub fn analyze<A: Analyzer>(&self, analyzer: &A, directory: &str) -> serde_json::Value {
        let root: PathBuf = self.path().join(directory);
        let config = Config::default();
        let files = FileSet::from_path(&root, &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(&root)).with_git_path(self.path());
        serde_json::to_value(analyzer.analyze(&ctx).unwrap()).unwrap()
    }

    /// The churn of each file of a directory, over all the history.
    pub fn churn(&self, directory: &str) -> serde_json::Value {
        self.analyze(
            &analyzers::churn::Analyzer::new().with_days(u32::MAX),
            directory,
        )
    }
}

/// Lines that are different, thus git can find the similarity of two files.
pub fn lines(count: usize) -> String {
    (0..count)
        .map(|line| format!("value_{line} = {line}\n"))
        .collect()
}
