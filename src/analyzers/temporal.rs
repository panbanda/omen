//! Temporal coupling analysis.
//!
//! Identifies files that frequently change together in version control.
//! Files with high temporal coupling that don't have explicit import
//! relationships may indicate hidden dependencies or poor module boundaries.
//!
//! # References
//!
//! - Ball, T., Kim, J., Porter, A., Siy, H. (1997) "If Your Version Control
//!   System Could Talk", Proceedings of the ICSE'97 Workshop
//!
//! # Coupling Strength
//!
//! Uses a symmetric formula: `cochanges / max(commits_a, commits_b)`
//! - 0.5 threshold for "strong" coupling is a heuristic
//! - Min cochanges (default 3) filters statistical noise
//!
//! # Hidden coupling
//!
//! Each coupling has the dependency between its files that the shared index
//! gives. A coupling is hidden when omen read the two files, resolves no edge
//! between them, and none of them is test code: see `Dependency`.

mod dependency;

pub use dependency::Dependency;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use jiff::Timestamp;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::core::{
    is_test_file, rfc3339, AnalysisContext, Analyzer as AnalyzerTrait, Error, Language, Result,
    RowFilter,
};
use crate::git::GitRepo;

/// Default minimum number of co-changes to consider files coupled.
pub const DEFAULT_MIN_COCHANGES: u32 = 3;

/// Default number of days to analyze.
pub const DEFAULT_DAYS: u32 = 30;

/// Threshold for considering coupling "strong" (>= 0.5).
pub const STRONG_COUPLING_THRESHOLD: f64 = 0.5;

/// Temporal coupling analyzer configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Number of days of history to analyze.
    pub days: u32,
    /// Minimum co-change count to report.
    pub min_cochanges: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            days: DEFAULT_DAYS,
            min_cochanges: DEFAULT_MIN_COCHANGES,
        }
    }
}

/// Temporal coupling analyzer.
pub struct Analyzer {
    config: Config,
    /// Look for the dependency between the files of each coupling.
    dependencies: bool,
    /// Give only the hidden couplings.
    hidden_only: bool,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// Creates a new temporal coupling analyzer with default config.
    pub fn new() -> Self {
        Self::with_config(Config::default())
    }

    /// Creates a new analyzer with the specified config.
    pub fn with_config(config: Config) -> Self {
        Self {
            config,
            dependencies: true,
            hidden_only: false,
        }
    }

    /// Without the dependencies, the analyzer reads only the history. The
    /// dependencies need the shared index of the source files.
    pub fn without_dependencies(mut self) -> Self {
        self.dependencies = false;
        self
    }

    /// Give only the couplings that are hidden. The summary is for all the
    /// couplings.
    pub fn with_hidden_only(mut self, hidden_only: bool) -> Self {
        self.hidden_only = hidden_only;
        self
    }

    /// Sets the number of days of history to analyze.
    pub fn with_days(mut self, days: u32) -> Self {
        self.config.days = days;
        self
    }

    /// Sets the minimum co-change count threshold.
    pub fn with_min_cochanges(mut self, min: u32) -> Self {
        self.config.min_cochanges = min;
        self
    }

    /// Analyzes temporal coupling in a repository.
    pub fn analyze_repo(&self, repo_path: &Path) -> Result<Analysis> {
        let git_repo = GitRepo::open(repo_path)?;
        self.analyze_with_git(&git_repo, repo_path)
    }

    /// Analyzes temporal coupling using an existing git repo.
    fn analyze_with_git(&self, git_repo: &GitRepo, _root: &Path) -> Result<Analysis> {
        self.analyze_with_git_filtered(git_repo, _root, false, &[])
    }

    /// Analyzes temporal coupling with optional test file exclusion.
    fn analyze_with_git_filtered(
        &self,
        git_repo: &GitRepo,
        _root: &Path,
        exclude_tests: bool,
        exclude_patterns: &[String],
    ) -> Result<Analysis> {
        let since_str =
            (self.config.days != u32::MAX).then(|| format!("{} days", self.config.days));
        let commits = git_repo.log_with_stats(since_str.as_deref(), None)?;
        self.analyze_commits_filtered(&commits, exclude_tests, exclude_patterns)
    }

    fn analyze_commits_filtered(
        &self,
        commits: &[crate::git::Commit],
        exclude_tests: bool,
        exclude_patterns: &[String],
    ) -> Result<Analysis> {
        let exclude_globs = if !exclude_patterns.is_empty() {
            let mut builder = globset::GlobSetBuilder::new();
            for pat in exclude_patterns {
                if let Ok(g) = globset::Glob::new(pat) {
                    builder.add(g);
                }
            }
            builder.build().ok()
        } else {
            None
        };

        // Track co-changes: normalized pair -> count
        let mut cochanges: HashMap<FilePair, u32> = HashMap::new();
        let mut file_paths = Vec::new();
        let mut file_ids: HashMap<String, u32> = HashMap::new();
        let mut file_commits = Vec::new();

        for commit in commits {
            let mut changed_files = Vec::with_capacity(commit.files.len());
            for file in &commit.files {
                let path = file.path.to_string_lossy();
                if exclude_tests && is_test_file(&file.path) {
                    continue;
                }
                if exclude_globs
                    .as_ref()
                    .is_some_and(|globs| globs.is_match(path.as_ref()))
                {
                    continue;
                }

                let id = if let Some(&id) = file_ids.get(path.as_ref()) {
                    id
                } else {
                    let id = file_paths.len() as u32;
                    let path = path.into_owned();
                    file_ids.insert(path.clone(), id);
                    file_paths.push(path);
                    file_commits.push(0);
                    id
                };
                changed_files.push(id);
            }

            // Update individual file commit counts
            for &file in &changed_files {
                file_commits[file as usize] += 1;
            }

            // Skip mega-commits (e.g. bulk renames, formatter runs).
            // Pairing all N files is O(N^2) and these commits rarely
            // indicate meaningful coupling.
            if changed_files.len() > 100 {
                continue;
            }

            // Record co-changes for all pairs
            for i in 0..changed_files.len() {
                for j in (i + 1)..changed_files.len() {
                    let pair =
                        FilePair::from_paths(changed_files[i], changed_files[j], &file_paths);
                    *cochanges.entry(pair).or_insert(0) += 1;
                }
            }
        }

        // Build coupling results, filtering by minimum threshold
        let mut couplings: Vec<FileCoupling> = cochanges
            .into_iter()
            .filter(|(_, count)| *count >= self.config.min_cochanges)
            .map(|(pair, cochange_count)| {
                let commits_a = file_commits[pair.a as usize];
                let commits_b = file_commits[pair.b as usize];
                let coupling_strength =
                    calculate_coupling_strength(cochange_count, commits_a, commits_b);

                FileCoupling {
                    file_a: file_paths[pair.a as usize].clone(),
                    file_b: file_paths[pair.b as usize].clone(),
                    cochange_count,
                    coupling_strength,
                    commits_a,
                    commits_b,
                    dependency: None,
                    is_hidden: false,
                }
            })
            .collect();

        rank_couplings(&mut couplings);

        let generated_at = Timestamp::now();
        let total_files = file_paths.len();
        let summary = calculate_summary(&couplings, total_files);

        Ok(Analysis {
            generated_at: rfc3339(generated_at),
            period_days: (self.config.days != u32::MAX).then_some(self.config.days),
            min_cochanges: self.config.min_cochanges,
            couplings,
            summary,
            churn_window: None,
            not_shown: None,
        })
    }

    /// Gives each coupling its dependency, and the summary its counts. The
    /// index is made only when there is a coupling.
    fn add_dependencies(&self, analysis: &mut Analysis, ctx: &AnalysisContext<'_>) -> Result<()> {
        if !analysis.couplings.is_empty() {
            let index = ctx.code_index()?;
            let pairs: Vec<(&str, &str)> = analysis
                .couplings
                .iter()
                .map(|coupling| (coupling.file_a.as_str(), coupling.file_b.as_str()))
                .collect();
            let mut facts = dependency::of_pairs(&index, &pairs);
            let without_edge = pairs
                .iter()
                .zip(&facts)
                .filter(|(_, facts)| facts.dependency == Dependency::None)
                .flat_map(|((left, right), _)| [*left, *right]);
            let generated = generated_go_files(ctx, without_edge);
            for ((left, right), facts) in pairs.iter().zip(&mut facts) {
                if facts.dependency == Dependency::None
                    && (generated.contains(*left) || generated.contains(*right))
                {
                    facts.dependency = Dependency::Unknown;
                }
            }
            for (coupling, facts) in analysis.couplings.iter_mut().zip(facts) {
                coupling.dependency = Some(facts.dependency);
                coupling.is_hidden = facts.dependency == Dependency::None && !facts.has_test_file;
            }
        }
        count_dependencies(&mut analysis.summary, &analysis.couplings);
        if self.hidden_only {
            let couplings = std::mem::take(&mut analysis.couplings);
            let (hidden, others) = couplings.into_iter().partition(|row| row.is_hidden);
            analysis.couplings = hidden;
            analysis.not_shown = Some(others);
        }
        Ok(())
    }
}

/// Counts the hidden couplings and the unknown dependencies.
fn count_dependencies(summary: &mut Summary, couplings: &[FileCoupling]) {
    let count = |test: fn(&FileCoupling) -> bool| couplings.iter().filter(|row| test(row)).count();
    summary.hidden_couplings = Some(count(|row| row.is_hidden));
    summary.unknown_dependencies = Some(count(|row| row.dependency == Some(Dependency::Unknown)));
}

/// The Go files that have the standard header of generated code. A generator
/// writes such a file from an input that omen does not know, thus a missing
/// edge tells nothing. No other language has a standard header.
fn generated_go_files<'a>(
    ctx: &AnalysisContext<'_>,
    files: impl Iterator<Item = &'a str>,
) -> HashSet<&'a str> {
    let files: HashSet<&str> = files
        .filter(|file| Language::detect(Path::new(file)) == Some(Language::Go))
        .collect();
    files
        .into_par_iter()
        .filter(|file| {
            let path = Path::new(file);
            let parsed = ctx.read_file(path).and_then(|content| {
                crate::parser::Parser::new().parse(&content, Language::Go, path)
            });
            parsed.is_ok_and(|parsed| {
                crate::index::security::has_generated_header(parsed.root_node(), &parsed.source)
            })
        })
        .collect()
}

/// Puts the strongest coupling first. Of two couplings with the same
/// strength, the one with more co-changes is first, because it has more
/// evidence. The paths break a tie: the pairs come from a hash map.
fn rank_couplings(couplings: &mut [FileCoupling]) {
    couplings.sort_by(|a, b| {
        b.coupling_strength
            .total_cmp(&a.coupling_strength)
            .then_with(|| b.cochange_count.cmp(&a.cochange_count))
            .then_with(|| a.file_a.cmp(&b.file_a))
            .then_with(|| a.file_b.cmp(&b.file_b))
    });
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "temporal"
    }

    fn description(&self) -> &'static str {
        "Find files that change together (hidden dependencies)"
    }

    /// A coupling is a row when one of its two files is selected. The summary
    /// is for all the selected couplings, also with `hidden_only`.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            let hidden_only = analysis.not_shown.is_some();
            let mut selected = std::mem::take(&mut analysis.couplings);
            selected.extend(analysis.not_shown.take().unwrap_or_default());
            selected
                .retain(|row| selection.contains(&row.file_a) || selection.contains(&row.file_b));
            rank_couplings(&mut selected);
            let has_dependencies = analysis.summary.hidden_couplings.is_some();
            analysis.summary = calculate_summary(&selected, analysis.summary.total_files_analyzed);
            if has_dependencies {
                count_dependencies(&mut analysis.summary, &selected);
            }
            analysis.churn_window = analysis
                .churn_window
                .take()
                .map(|window| window.for_rows(selected.len()));
            if hidden_only {
                let (hidden, others) = selected.into_iter().partition(|row| row.is_hidden);
                analysis.couplings = hidden;
                analysis.not_shown = Some(others);
            } else {
                analysis.couplings = selected;
            }
        })
    }

    fn requires_git(&self) -> bool {
        true
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        if ctx.git_path.is_none() {
            return Err(Error::git(
                "Temporal coupling analysis requires git history",
            ));
        }

        let since = format!("{} days", self.config.days);
        let commits = ctx.git_log_with_stats(Some(&since), None)?;
        let exclude_tests = ctx.config.exclude_tests;
        let exclude_patterns = &ctx.config.exclude_patterns;
        let mut analysis =
            self.analyze_commits_filtered(&commits, exclude_tests, exclude_patterns)?;
        analysis.churn_window = ctx
            .churn_window(self.config.days, commits.len())
            .map(|window| window.for_rows(analysis.couplings.len()));
        if self.dependencies {
            self.add_dependencies(&mut analysis, ctx)?;
        }
        Ok(analysis)
    }
}

/// Represents an unordered pair of files (normalized alphabetically).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FilePair {
    a: u32,
    b: u32,
}

impl FilePair {
    /// Creates a pair whose IDs preserve alphabetical path output ordering.
    fn from_paths(a: u32, b: u32, paths: &[String]) -> Self {
        if paths[a as usize] <= paths[b as usize] {
            Self { a, b }
        } else {
            Self { a: b, b: a }
        }
    }
}

/// Calculates the coupling strength between two files.
/// Strength = cochanges / max(commits_a, commits_b), capped at 1.0.
pub fn calculate_coupling_strength(cochanges: u32, commits_a: u32, commits_b: u32) -> f64 {
    let max_commits = commits_a.max(commits_b);
    if max_commits == 0 {
        return 0.0;
    }
    let strength = f64::from(cochanges) / f64::from(max_commits);
    strength.min(1.0)
}

/// Calculates summary statistics from couplings.
fn calculate_summary(couplings: &[FileCoupling], total_files: usize) -> Summary {
    let total_couplings = couplings.len();

    if couplings.is_empty() {
        return Summary {
            total_couplings: 0,
            strong_couplings: 0,
            avg_coupling_strength: 0.0,
            max_coupling_strength: 0.0,
            total_files_analyzed: total_files,
            ..Summary::default()
        };
    }

    // Couplings are sorted by strength descending, so first is max
    let max_coupling_strength = couplings[0].coupling_strength;

    let mut sum = 0.0;
    let mut strong_count = 0;
    for c in couplings {
        sum += c.coupling_strength;
        if c.coupling_strength >= STRONG_COUPLING_THRESHOLD {
            strong_count += 1;
        }
    }

    Summary {
        total_couplings,
        strong_couplings: strong_count,
        avg_coupling_strength: sum / total_couplings as f64,
        max_coupling_strength,
        total_files_analyzed: total_files,
        ..Summary::default()
    }
}

/// Temporal coupling analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    /// When the analysis was generated.
    pub generated_at: String,
    /// The days of history that the analysis read. `None` is all the history.
    pub period_days: Option<u32>,
    /// Minimum co-change threshold used.
    pub min_cochanges: u32,
    /// File couplings found, sorted by strength descending.
    pub couplings: Vec<FileCoupling>,
    /// Summary statistics.
    pub summary: Summary,
    /// The window that gave these numbers. See `crate::git::ChurnWindow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub churn_window: Option<crate::git::ChurnWindow>,
    /// The couplings that `hidden_only` leaves out. The summary counts them.
    #[serde(skip)]
    pub not_shown: Option<Vec<FileCoupling>>,
}

/// Represents the temporal coupling between two files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCoupling {
    /// First file in the pair.
    pub file_a: String,
    /// Second file in the pair.
    pub file_b: String,
    /// Number of times files changed together.
    pub cochange_count: u32,
    /// Coupling strength (0.0 - 1.0).
    pub coupling_strength: f64,
    /// Total commits touching file_a.
    pub commits_a: u32,
    /// Total commits touching file_b.
    pub commits_b: u32,
    /// What omen knows about the dependency between the two files. The value is
    /// absent when the caller did not ask for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency: Option<Dependency>,
    /// The dependency is `none` and no file of the pair is a test.
    #[serde(skip)]
    pub is_hidden: bool,
}

/// Aggregate statistics for temporal coupling analysis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    /// Total number of file couplings found.
    pub total_couplings: usize,
    /// Number of strong couplings (strength >= 0.5).
    pub strong_couplings: usize,
    /// Average coupling strength across all pairs.
    pub avg_coupling_strength: f64,
    /// Maximum coupling strength found.
    pub max_coupling_strength: f64,
    /// Total number of files analyzed.
    pub total_files_analyzed: usize,
    /// Number of couplings with the dependency `none` and without a test file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_couplings: Option<usize>,
    /// Number of couplings with the dependency `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown_dependencies: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Selection;
    use std::path::PathBuf;

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert_eq!(config.days, DEFAULT_DAYS);
        assert_eq!(config.min_cochanges, DEFAULT_MIN_COCHANGES);
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.config.days, DEFAULT_DAYS);
        assert_eq!(analyzer.config.min_cochanges, DEFAULT_MIN_COCHANGES);
    }

    #[test]
    fn test_analyzer_with_days() {
        let analyzer = Analyzer::new().with_days(60);
        assert_eq!(analyzer.config.days, 60);
    }

    #[test]
    fn test_analyzer_with_min_cochanges() {
        let analyzer = Analyzer::new().with_min_cochanges(5);
        assert_eq!(analyzer.config.min_cochanges, 5);
    }

    #[test]
    fn test_analyzer_with_config() {
        let config = Config {
            days: 90,
            min_cochanges: 10,
        };
        let analyzer = Analyzer::with_config(config);
        assert_eq!(analyzer.config.days, 90);
        assert_eq!(analyzer.config.min_cochanges, 10);
    }

    #[test]
    fn test_file_pair_normalization() {
        let paths = vec!["b.rs".to_string(), "a.rs".to_string()];
        let pair1 = FilePair::from_paths(0, 1, &paths);
        let pair2 = FilePair::from_paths(1, 0, &paths);
        assert_eq!(pair1.a, 1);
        assert_eq!(pair1.b, 0);
        assert_eq!(pair1, pair2);
    }

    #[test]
    fn test_file_pair_same_order() {
        let paths = vec!["z.rs".to_string(), "a.rs".to_string()];
        let pair = FilePair::from_paths(0, 1, &paths);
        assert_eq!(pair.a, 1);
        assert_eq!(pair.b, 0);
    }

    #[test]
    fn test_coupling_strength_zero_commits() {
        let strength = calculate_coupling_strength(5, 0, 0);
        assert_eq!(strength, 0.0);
    }

    #[test]
    fn test_coupling_strength_normal() {
        // 3 cochanges, file A changed 10 times, file B changed 5 times
        // strength = 3 / max(10, 5) = 3/10 = 0.3
        let strength = calculate_coupling_strength(3, 10, 5);
        assert!((strength - 0.3).abs() < 0.001);
    }

    #[test]
    fn test_coupling_strength_perfect() {
        // 5 cochanges, both files changed 5 times = perfect coupling
        let strength = calculate_coupling_strength(5, 5, 5);
        assert!((strength - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_coupling_strength_capped_at_one() {
        // Edge case: more cochanges than individual commits (shouldn't happen but handle it)
        let strength = calculate_coupling_strength(10, 5, 5);
        assert_eq!(strength, 1.0);
    }

    #[test]
    fn test_coupling_strength_asymmetric() {
        // 4 cochanges, file A changed 4 times, file B changed 8 times
        // strength = 4 / max(4, 8) = 4/8 = 0.5
        let strength = calculate_coupling_strength(4, 4, 8);
        assert!((strength - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_summary_empty() {
        let summary = calculate_summary(&[], 0);
        assert_eq!(summary.total_couplings, 0);
        assert_eq!(summary.strong_couplings, 0);
        assert_eq!(summary.avg_coupling_strength, 0.0);
        assert_eq!(summary.max_coupling_strength, 0.0);
        assert_eq!(summary.total_files_analyzed, 0);
    }

    #[test]
    fn test_summary_single_coupling() {
        let couplings = vec![FileCoupling {
            file_a: "a.rs".to_string(),
            file_b: "b.rs".to_string(),
            cochange_count: 5,
            coupling_strength: 0.8,
            commits_a: 5,
            commits_b: 6,
            dependency: None,
            is_hidden: false,
        }];
        let summary = calculate_summary(&couplings, 2);
        assert_eq!(summary.total_couplings, 1);
        assert_eq!(summary.strong_couplings, 1); // 0.8 >= 0.5
        assert!((summary.avg_coupling_strength - 0.8).abs() < 0.001);
        assert!((summary.max_coupling_strength - 0.8).abs() < 0.001);
        assert_eq!(summary.total_files_analyzed, 2);
    }

    #[test]
    fn test_summary_multiple_couplings() {
        let couplings = vec![
            FileCoupling {
                file_a: "a.rs".to_string(),
                file_b: "b.rs".to_string(),
                cochange_count: 5,
                coupling_strength: 0.9,
                commits_a: 5,
                commits_b: 5,
                dependency: None,
                is_hidden: false,
            },
            FileCoupling {
                file_a: "c.rs".to_string(),
                file_b: "d.rs".to_string(),
                cochange_count: 3,
                coupling_strength: 0.5,
                commits_a: 6,
                commits_b: 6,
                dependency: None,
                is_hidden: false,
            },
            FileCoupling {
                file_a: "e.rs".to_string(),
                file_b: "f.rs".to_string(),
                cochange_count: 3,
                coupling_strength: 0.3,
                commits_a: 10,
                commits_b: 10,
                dependency: None,
                is_hidden: false,
            },
        ];
        let summary = calculate_summary(&couplings, 6);
        assert_eq!(summary.total_couplings, 3);
        assert_eq!(summary.strong_couplings, 2); // 0.9 and 0.5 are >= 0.5
        assert!((summary.avg_coupling_strength - ((0.9 + 0.5 + 0.3) / 3.0)).abs() < 0.001);
        assert!((summary.max_coupling_strength - 0.9).abs() < 0.001);
        assert_eq!(summary.total_files_analyzed, 6);
    }

    #[test]
    fn test_summary_no_strong_couplings() {
        let couplings = vec![
            FileCoupling {
                file_a: "a.rs".to_string(),
                file_b: "b.rs".to_string(),
                cochange_count: 3,
                coupling_strength: 0.3,
                commits_a: 10,
                commits_b: 10,
                dependency: None,
                is_hidden: false,
            },
            FileCoupling {
                file_a: "c.rs".to_string(),
                file_b: "d.rs".to_string(),
                cochange_count: 3,
                coupling_strength: 0.2,
                commits_a: 15,
                commits_b: 15,
                dependency: None,
                is_hidden: false,
            },
        ];
        let summary = calculate_summary(&couplings, 4);
        assert_eq!(summary.total_couplings, 2);
        assert_eq!(summary.strong_couplings, 0); // Neither >= 0.5
    }

    #[test]
    fn test_file_coupling_fields() {
        let coupling = FileCoupling {
            file_a: "src/lib.rs".to_string(),
            file_b: "src/main.rs".to_string(),
            cochange_count: 10,
            coupling_strength: 0.75,
            commits_a: 12,
            commits_b: 13,
            dependency: None,
            is_hidden: false,
        };
        assert_eq!(coupling.file_a, "src/lib.rs");
        assert_eq!(coupling.file_b, "src/main.rs");
        assert_eq!(coupling.cochange_count, 10);
        assert!((coupling.coupling_strength - 0.75).abs() < 0.001);
        assert_eq!(coupling.commits_a, 12);
        assert_eq!(coupling.commits_b, 13);
    }

    #[test]
    fn test_analysis_serialization() {
        let analysis = Analysis {
            generated_at: "2024-01-01T00:00:00Z".to_string(),
            period_days: Some(30),
            churn_window: None,
            not_shown: None,
            min_cochanges: 3,
            couplings: vec![FileCoupling {
                file_a: "a.rs".to_string(),
                file_b: "b.rs".to_string(),
                cochange_count: 5,
                coupling_strength: 0.8,
                commits_a: 5,
                commits_b: 6,
                dependency: None,
                is_hidden: false,
            }],
            summary: Summary {
                total_couplings: 1,
                strong_couplings: 1,
                avg_coupling_strength: 0.8,
                max_coupling_strength: 0.8,
                total_files_analyzed: 2,
                hidden_couplings: None,
                unknown_dependencies: None,
            },
        };

        let json = serde_json::to_string(&analysis).unwrap();
        assert!(json.contains("\"period_days\":30"));
        assert!(json.contains("\"min_cochanges\":3"));
        assert!(json.contains("\"coupling_strength\":0.8"));
    }

    #[test]
    fn test_analyzer_trait_implementation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "temporal");
        assert!(analyzer.description().contains("change together"));
        assert!(analyzer.requires_git());
    }

    #[test]
    fn test_strong_coupling_threshold() {
        // Test that the threshold constant is correct
        assert!((STRONG_COUPLING_THRESHOLD - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_file_pair_hash_equality() {
        // Test that equal pairs have equal hashes (for HashMap)
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let paths = vec!["z.rs".to_string(), "a.rs".to_string()];
        let pair1 = FilePair::from_paths(0, 1, &paths);
        let pair2 = FilePair::from_paths(1, 0, &paths);

        let mut hasher1 = DefaultHasher::new();
        pair1.hash(&mut hasher1);
        let hash1 = hasher1.finish();

        let mut hasher2 = DefaultHasher::new();
        pair2.hash(&mut hasher2);
        let hash2 = hasher2.finish();

        assert_eq!(hash1, hash2);
    }

    #[test]
    fn test_analyze_with_git_collects_file_changes() {
        // Verifies that analyze_with_git uses log_with_stats() to get
        // file-level changes, not log() which returns empty file lists.
        use crate::git::GitRepo;
        use std::path::PathBuf;

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

        // Open the omen repo itself
        let git_repo = match GitRepo::open(&repo_root) {
            Ok(repo) => repo,
            Err(_) => return, // Skip if not in a git repo
        };

        // Use a longer time window to ensure we have file changes
        let analyzer = Analyzer::new().with_days(365).with_min_cochanges(1);
        let result = analyzer.analyze_with_git(&git_repo, &repo_root).unwrap();

        // The omen repo has git history with file changes.
        // If analyze_with_git works correctly and there are files that changed together,
        // we should have some data in file_commits tracking.
        // With min_cochanges=1, any files that changed together at least once should appear.
        // Even if no couplings meet the threshold, the function should process commits with files.

        // The key assertion: if commits have files, we can verify by checking
        // that the summary shows files were analyzed (even if no couplings found).
        // With empty file lists, total_files_analyzed would be 0.
        assert!(
            result.summary.total_files_analyzed > 0 || !result.couplings.is_empty(),
            "temporal analysis should process file changes from git history"
        );
    }

    #[test]
    fn test_exclude_tests_of_the_configuration_applies_to_coupling() {
        use crate::config::Config as AppConfig;
        use crate::core::FileSet;
        use std::process::Command;

        let temp_dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(temp_dir.path())
                .status()
                .unwrap()
                .success());
        };
        run(&["init"]);
        run(&["config", "user.email", "test@test.com"]);
        run(&["config", "user.name", "Test"]);
        std::fs::create_dir(temp_dir.path().join("tests")).unwrap();
        for round in 0..2 {
            std::fs::write(
                temp_dir.path().join("lib.rs"),
                format!("fn f{round}() {{}}"),
            )
            .unwrap();
            std::fs::write(
                temp_dir.path().join("tests/it.rs"),
                format!("fn t{round}() {{}}"),
            )
            .unwrap();
            run(&["add", "."]);
            run(&["commit", "-m", &format!("round {round}")]);
        }

        let couplings = |exclude_tests: bool| {
            let config = AppConfig {
                exclude_tests,
                ..AppConfig::default()
            };
            let files = FileSet::from_path(temp_dir.path(), &config).unwrap();
            let ctx = AnalysisContext::new(&files, &config, Some(temp_dir.path()))
                .with_git_path(temp_dir.path());
            Analyzer::new()
                .with_days(365)
                .with_min_cochanges(1)
                .analyze(&ctx)
                .unwrap()
                .couplings
                .len()
        };
        assert_eq!(couplings(false), 1);
        assert_eq!(couplings(true), 0);
    }

    #[test]
    fn test_mega_commit_skipped_for_pairing() {
        // Verify that commits with >100 files do not generate co-change pairs,
        // but individual file commit counts are still tracked.
        use crate::git::GitRepo;
        use std::process::Command;

        let temp_dir = tempfile::tempdir().unwrap();

        // Initialize git repo
        Command::new("git")
            .args(["init"])
            .current_dir(temp_dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@test.com"])
            .current_dir(temp_dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(temp_dir.path())
            .output()
            .unwrap();

        // Create 101 source files (exceeds the 100-file threshold)
        for i in 0..101 {
            std::fs::write(
                temp_dir.path().join(format!("file_{i}.rs")),
                format!("fn f{i}() {{}}"),
            )
            .unwrap();
        }

        Command::new("git")
            .args(["add", "."])
            .current_dir(temp_dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "mega commit with 101 files"])
            .current_dir(temp_dir.path())
            .output()
            .unwrap();

        let git_repo = GitRepo::open(temp_dir.path()).unwrap();
        let analyzer = Analyzer::new().with_days(365).with_min_cochanges(1);
        let result = analyzer
            .analyze_with_git(&git_repo, temp_dir.path())
            .unwrap();

        // The mega-commit should be skipped for pairing, so no couplings
        assert!(
            result.couplings.is_empty(),
            "mega-commits (>100 files) should not produce co-change pairs, got {}",
            result.couplings.len()
        );
    }

    #[test]
    fn test_is_test_file_go() {
        assert!(is_test_file("pkg/auth/handler_test.go"));
        assert!(is_test_file("internal/service_test.go"));
        assert!(!is_test_file("pkg/auth/handler.go"));
        assert!(!is_test_file("cmd/server/main.go"));
    }

    #[test]
    fn test_is_test_file_rust() {
        // Rust inline tests (#[cfg(test)]) are in the same file, so not detected
        // here. But integration tests in tests/ directory are.
        assert!(is_test_file("tests/integration.rs"));
        assert!(is_test_file("tests/common/mod.rs"));
        assert!(!is_test_file("src/lib.rs"));
        assert!(!is_test_file("src/analyzers/temporal.rs"));
    }

    #[test]
    fn test_is_test_file_python() {
        assert!(is_test_file("tests/test_auth.py"));
        assert!(is_test_file("test_utils.py"));
        assert!(is_test_file("tests/unit/test_models.py"));
        assert!(!is_test_file("src/auth.py"));
        assert!(!is_test_file("app/models.py"));
    }

    #[test]
    fn test_is_test_file_typescript_javascript() {
        assert!(is_test_file("src/components/Button.test.tsx"));
        assert!(is_test_file("src/utils/helpers.spec.ts"));
        assert!(is_test_file("lib/api.test.js"));
        assert!(is_test_file("__tests__/App.test.jsx"));
        assert!(!is_test_file("src/components/Button.tsx"));
        assert!(!is_test_file("src/index.ts"));
        assert!(!is_test_file("lib/api.js"));
    }

    #[test]
    fn test_is_test_file_java() {
        assert!(is_test_file("src/test/java/com/example/FooTest.java"));
        assert!(is_test_file("test/com/example/BarTest.java"));
        assert!(!is_test_file("src/main/java/com/example/Foo.java"));
        assert!(!is_test_file("src/App.java"));
    }

    #[test]
    fn test_is_test_file_ruby() {
        assert!(is_test_file("spec/models/user_spec.rb"));
        assert!(is_test_file("spec/controllers/auth_spec.rb"));
        assert!(is_test_file("test/models/user_test.rb"));
        assert!(!is_test_file("app/models/user.rb"));
        assert!(!is_test_file("lib/auth.rb"));
    }

    #[test]
    fn test_is_test_file_c_cpp_csharp() {
        assert!(is_test_file("tests/test_parser.c"));
        assert!(is_test_file("test/memory_test.cpp"));
        assert!(is_test_file("tests/unit/allocator_test.c"));
        assert!(!is_test_file("src/parser.c"));
        assert!(!is_test_file("src/memory.cpp"));
        assert!(!is_test_file("src/Services/Auth.cs"));
    }

    #[test]
    fn test_is_test_file_php() {
        assert!(is_test_file("tests/Unit/AuthTest.php"));
        assert!(is_test_file("tests/Feature/LoginTest.php"));
        assert!(!is_test_file("app/Http/Controllers/AuthController.php"));
        assert!(!is_test_file("src/Service.php"));
    }

    #[test]
    fn test_is_test_file_bash() {
        assert!(is_test_file("test/setup.sh"));
        assert!(is_test_file("tests/run_tests.sh"));
        assert!(!is_test_file("scripts/deploy.sh"));
        assert!(!is_test_file("bin/start.sh"));
    }

    #[test]
    fn test_is_test_file_fixtures_and_mocks() {
        assert!(is_test_file("__mocks__/api.ts"));
        assert!(is_test_file("fixtures/data.json"));
        assert!(is_test_file("testdata/sample.txt"));
    }

    #[test]
    fn test_is_test_file_non_test_across_languages() {
        assert!(!is_test_file("src/main.rs"));
        assert!(!is_test_file("lib/auth.py"));
        assert!(!is_test_file("app/models/user.rb"));
        assert!(!is_test_file("src/components/Button.tsx"));
        assert!(!is_test_file("cmd/server/main.go"));
        assert!(!is_test_file("internal/handler.go"));
        assert!(!is_test_file("pkg/service.go"));
        assert!(!is_test_file("src/main/java/App.java"));
    }

    /// A repository in which each file changes three times in the same commits.
    fn repository(sources: &[(&str, &str)]) -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
                .args(arguments)
                .current_dir(directory.path())
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "{arguments:?}");
        };
        git(&["init", "--quiet"]);
        for round in 0..3 {
            for (name, text) in sources {
                let path = directory.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, format!("{text}{}", "\n".repeat(round))).unwrap();
            }
            git(&["add", "--all"]);
            git(&["commit", "--quiet", "--no-gpg-sign", "-m", "change"]);
        }
        directory
    }

    /// The analysis with the test files, which the default configuration
    /// removes.
    fn analysis_of(directory: &Path, analyzer: Analyzer) -> Analysis {
        let config = crate::config::Config {
            exclude_tests: false,
            ..Default::default()
        };
        let files = crate::core::FileSet::from_path(directory, &config).unwrap();
        let context =
            AnalysisContext::new(&files, &config, Some(directory)).with_git_path(directory);
        analyzer.analyze(&context).unwrap()
    }

    /// The files and the dependency of each coupling.
    fn rows(analysis: &Analysis) -> Vec<(&str, &str, Option<Dependency>)> {
        analysis
            .couplings
            .iter()
            .map(|row| (row.file_a.as_str(), row.file_b.as_str(), row.dependency))
            .collect()
    }

    const HIDDEN_SOURCES: &[(&str, &str)] = &[
        ("a.py", "from b import b\n\nb()\n"),
        ("b.py", "def b():\n    pass\n"),
        ("c.py", "def c():\n    pass\n"),
        ("test_c.py", "def test_c():\n    pass\n"),
        ("uv.lock", "version = 1\n"),
    ];

    #[test]
    fn test_a_hidden_coupling_has_no_edge_and_no_test_file() {
        use Dependency::{Import, None as NoEdge, Unknown};
        let directory = repository(HIDDEN_SOURCES);
        let analysis = analysis_of(directory.path(), Analyzer::new());
        assert_eq!(
            rows(&analysis),
            [
                ("a.py", "b.py", Some(Import)),
                ("a.py", "c.py", Some(NoEdge)),
                ("a.py", "test_c.py", Some(NoEdge)),
                ("a.py", "uv.lock", Some(Unknown)),
                ("b.py", "c.py", Some(NoEdge)),
                ("b.py", "test_c.py", Some(NoEdge)),
                ("b.py", "uv.lock", Some(Unknown)),
                ("c.py", "test_c.py", Some(NoEdge)),
                ("c.py", "uv.lock", Some(Unknown)),
                ("test_c.py", "uv.lock", Some(Unknown)),
            ]
        );
        assert_eq!(analysis.summary.hidden_couplings, Some(2));
        assert_eq!(analysis.summary.unknown_dependencies, Some(4));
    }

    #[test]
    fn test_hidden_only_keeps_the_summary_of_all_couplings() {
        let directory = repository(HIDDEN_SOURCES);
        let all = analysis_of(directory.path(), Analyzer::new());
        let hidden = analysis_of(directory.path(), Analyzer::new().with_hidden_only(true));
        assert_eq!(
            rows(&hidden),
            [
                ("a.py", "c.py", Some(Dependency::None)),
                ("b.py", "c.py", Some(Dependency::None)),
            ]
        );
        assert_eq!(
            serde_json::to_value(&hidden.summary).unwrap(),
            serde_json::to_value(&all.summary).unwrap()
        );
    }

    /// A filter of the rows gives the counts of the couplings that it selects,
    /// also when only the hidden ones are rows.
    #[test]
    fn test_a_row_filter_counts_the_dependencies_of_the_selected_couplings() {
        let directory = repository(HIDDEN_SOURCES);
        let selection = Selection::default().with_paths([PathBuf::from("b.py")]);
        let filtered = |analyzer: Analyzer| {
            let mut analysis = analysis_of(directory.path(), analyzer);
            Analyzer::new().row_filter().unwrap()(&mut analysis, &selection);
            analysis
        };
        let all = filtered(Analyzer::new());
        assert_eq!(all.couplings.len(), 4);
        assert_eq!(all.summary.total_couplings, 4);
        assert_eq!(all.summary.hidden_couplings, Some(1));
        assert_eq!(all.summary.unknown_dependencies, Some(1));
        let hidden = filtered(Analyzer::new().with_hidden_only(true));
        assert_eq!(rows(&hidden), [("b.py", "c.py", Some(Dependency::None))]);
        assert_eq!(
            serde_json::to_value(&hidden.summary).unwrap(),
            serde_json::to_value(&all.summary).unwrap()
        );
    }

    #[test]
    fn test_a_generated_go_file_has_an_unknown_dependency() {
        let directory = repository(&[
            ("p/a.go", "package p\n\nfunc A() {}\n"),
            ("p/b.go", "package p\n\nfunc B() {}\n"),
            (
                "p/g.go",
                "// Code generated by tool. DO NOT EDIT.\n\npackage p\n\nfunc G() {}\n",
            ),
        ]);
        let analysis = analysis_of(directory.path(), Analyzer::new());
        for (left, right, dependency) in rows(&analysis) {
            let expected = if right == "p/g.go" {
                Dependency::Unknown
            } else {
                Dependency::None
            };
            assert_eq!(dependency, Some(expected), "{left} {right}");
        }
        assert_eq!(analysis.summary.hidden_couplings, Some(1));
    }

    #[test]
    fn test_no_coupling_gives_a_count_of_zero_and_no_index() {
        let directory = repository(&[("a.py", "a = 1\n")]);
        let config = crate::config::Config::default();
        let files = crate::core::FileSet::from_path(directory.path(), &config).unwrap();
        let context = AnalysisContext::new(&files, &config, Some(directory.path()))
            .with_git_path(directory.path());
        let analysis = Analyzer::new().analyze(&context).unwrap();
        assert_eq!(analysis.summary.hidden_couplings, Some(0));
        assert!(context.code_index_if_built().is_none());
    }

    #[test]
    fn test_without_dependencies_the_keys_are_absent() {
        let directory = repository(HIDDEN_SOURCES);
        let analysis = analysis_of(directory.path(), Analyzer::new().without_dependencies());
        let value = serde_json::to_value(&analysis).unwrap();
        assert!(value["couplings"][0].get("dependency").is_none());
        assert!(value["summary"].get("hidden_couplings").is_none());
    }
}
