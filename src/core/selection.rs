//! The files that the filters of a command select.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use globset::GlobMatcher;

use super::file_set::flag_glob;
use super::Result;

/// The filters of a command: `--changed-since`, `--glob`, and `--exclude`, or
/// the one file that the `path` of an MCP tool names.
///
/// It is a rule for a path and not a list of files, because a history
/// analyzer also has rows for files that are not source code.
///
/// An analyzer that reads each file alone gets only the selected files. For
/// each other analyzer the filters select the rows of the result and not the
/// input: a caller, a copy, or a rank comes from a file that is not selected.
/// See [`Analyzer::row_filter`](super::Analyzer::row_filter).
#[derive(Debug, Clone, Default)]
pub struct Selection {
    paths: Option<HashSet<PathBuf>>,
    globs: Vec<GlobMatcher>,
    excludes: Vec<GlobMatcher>,
}

impl Selection {
    /// Keeps only these paths. They are from the root of the file set.
    pub fn with_paths(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        self.paths = Some(paths.into_iter().collect());
        self
    }

    /// Keeps only the paths that agree with the pattern of `--glob`. A pattern
    /// that is not a glob is an error.
    pub fn with_glob(mut self, pattern: &str) -> Result<Self> {
        self.globs.push(flag_glob("--glob", pattern)?);
        Ok(self)
    }

    /// Removes the paths that agree with the pattern of `--exclude`. A pattern
    /// that is not a glob is an error.
    pub fn with_exclude(mut self, pattern: &str) -> Result<Self> {
        self.excludes.push(flag_glob("--exclude", pattern)?);
        Ok(self)
    }

    /// The filters select this path. A pattern agrees with the path or with
    /// the name of the file.
    pub fn contains(&self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref();
        let path = path.strip_prefix(".").unwrap_or(path);
        let agrees = |glob: &GlobMatcher| {
            glob.is_match(path) || path.file_name().is_some_and(|name| glob.is_match(name))
        };
        self.paths.as_ref().is_none_or(|paths| paths.contains(path))
            && self.globs.iter().all(agrees)
            && !self.excludes.iter().any(agrees)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_filter_applies_to_the_path_and_a_pattern_also_to_the_name() {
        let all = Selection::default();
        assert!(all.contains("a/b.py"));

        let paths = Selection::default().with_paths([PathBuf::from("a/b.py")]);
        assert!(paths.contains("a/b.py"));
        assert!(paths.contains("./a/b.py"));
        assert!(!paths.contains("b.py"));

        let glob = Selection::default().with_glob("b.*").unwrap();
        assert!(glob.contains("a/b.py"));
        assert!(!glob.contains("a/c.py"));

        let both = glob.with_exclude("a/**").unwrap();
        assert!(!both.contains("a/b.py"));
        assert!(both.contains("c/b.py"));
        assert!(Selection::default().with_exclude("{a").is_err());
    }
}
