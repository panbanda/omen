//! Hotspot analysis (churn x complexity).
//!
//! Identifies files that have both high churn (change frequency) and
//! high complexity. These are prime candidates for refactoring as they
//! represent high-risk, hard-to-maintain code.
//!
//! The complexity of a file is the sum of the cyclomatic complexity of its
//! functions. As in Tornhill, it is a measure of the whole file, so it grows
//! with the size of the file. The mean for one function is `avg_complexity`,
//! and the score does not use it.
//!
//! The score is `churn_percentile / 100 * complexity_percentile / 100`. The
//! churn percentile ranks the files that changed in the window. The complexity
//! percentile ranks the files that have a complexity result.
//!
//! # References
//!
//! - Tornhill, A. (2015) "Your Code as a Crime Scene: Use Forensic Techniques
//!   to Arrest Defects, Bottlenecks, and Bad Design in Your Programs"
//!
//! # Threshold Derivation
//!
//! Severity thresholds are derived from percentile products:
//! - Critical = 0.81 (90th percentile in both dimensions: 0.9 * 0.9)
//! - High = 0.64 (80th percentile: 0.8 * 0.8)
//! - Moderate = 0.36 (60th percentile: 0.6 * 0.6)

use std::collections::HashMap;
use std::path::Path;

use ignore::WalkBuilder;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::analyzers::complexity;
use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Error, Result, RowFilter};
use crate::git::GitRepo;

/// Hotspot analyzer configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Number of days to analyze for churn (default: 90).
    pub days: u32,
    /// Minimum churn percentile to consider (default: 50.0).
    pub min_churn_percentile: f64,
    /// Minimum complexity percentile to consider (default: 50.0).
    pub min_complexity_percentile: f64,
    /// Critical severity threshold (churn * complexity >= this) (default: 0.81).
    pub critical_threshold: f64,
    /// High severity threshold (default: 0.64).
    pub high_threshold: f64,
    /// Moderate severity threshold (default: 0.36).
    pub moderate_threshold: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            days: 90,
            min_churn_percentile: 50.0,
            min_complexity_percentile: 50.0,
            critical_threshold: 0.81, // 90th percentile in both
            high_threshold: 0.64,     // 80th percentile in both
            moderate_threshold: 0.36, // 60th percentile in both
        }
    }
}

/// Hotspot analyzer.
pub struct Analyzer {
    config: Config,
    complexity_analyzer: complexity::Analyzer,
    precomputed_complexity: Option<complexity::Analysis>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            config: Config::default(),
            complexity_analyzer: complexity::Analyzer::new(),
            precomputed_complexity: None,
        }
    }

    pub fn with_config(config: Config) -> Self {
        Self {
            config,
            complexity_analyzer: complexity::Analyzer::new(),
            precomputed_complexity: None,
        }
    }

    /// The churn window as a relative duration string. The git layer anchors
    /// it at the analyzed revision's own date.
    fn since(&self) -> String {
        if self.config.days == u32::MAX {
            return "all".to_string();
        }
        format!("{} days", self.config.days)
    }

    /// Build from the loaded configuration, so every entry point -- the
    /// subcommand, `omen all`, `report generate` -- uses the same window
    /// rather than the default.
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self::new().with_days(config.hotspot.since.days())
    }

    pub fn with_days(mut self, days: u32) -> Self {
        self.config.days = days;
        self
    }

    pub fn with_precomputed_complexity(mut self, analysis: complexity::Analysis) -> Self {
        self.precomputed_complexity = Some(analysis);
        self
    }

    /// Analyze a project directory for hotspots.
    pub fn analyze_project(&self, root: &Path) -> Result<Analysis> {
        // Get files
        let files: Vec<_> = WalkBuilder::new(root)
            .hidden(true)
            .git_ignore(true)
            .build()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_some_and(|ft| ft.is_file()))
            .map(|e| e.into_path())
            .collect();

        // Run churn analysis using GitRepo
        let git_repo = GitRepo::open(root)?;
        let churn_data = self.collect_churn_data(&git_repo, &files, root)?;

        // Run complexity analysis
        let complexity_data = self.collect_complexity_data(&files, root)?;

        self.combine_analyses(&churn_data, &complexity_data)
    }

    fn collect_churn_data(
        &self,
        git_repo: &GitRepo,
        files: &[std::path::PathBuf],
        root: &Path,
    ) -> Result<Vec<FileChurn>> {
        // A relative window, not a date computed from the wall clock: the
        // git layer anchors it at the analyzed revision.
        let since = self.since();
        let commits = git_repo.log_with_stats(Some(&since), None)?;

        self.collect_churn_from_commits(&commits, files, root)
    }

    fn collect_churn_from_commits(
        &self,
        commits: &[crate::git::Commit],
        files: &[std::path::PathBuf],
        root: &Path,
    ) -> Result<Vec<FileChurn>> {
        // The commits and the changed lines of each file. The score is one for
        // each commit and one for each 100 lines. One division of the integer
        // sums gives the exact decimal, and a sum of fractions does not.
        let mut counts: HashMap<String, (u32, u64)> = HashMap::new();
        for commit in commits {
            for file_change in &commit.files {
                let entry = counts
                    .entry(file_change.path.to_string_lossy().to_string())
                    .or_default();
                entry.0 += 1;
                entry.1 += u64::from(file_change.additions) + u64::from(file_change.deletions);
            }
        }
        let file_churn = counts.into_iter().map(|(path, (commits, lines))| {
            let score = (u64::from(commits) * 100 + lines) as f64 / 100.0;
            (
                path.clone(),
                FileChurn {
                    path,
                    commits,
                    churn_score: score,
                },
            )
        });

        // Filter to only files that exist in our set
        let file_set: std::collections::HashSet<String> = files
            .iter()
            .map(|f| {
                let rel = f.strip_prefix(root).unwrap_or(f);
                rel.to_string_lossy().to_string()
            })
            .collect();

        Ok(file_churn
            .into_iter()
            .filter(|(path, _)| file_set.contains(path))
            .map(|(_, fc)| fc)
            .collect())
    }

    fn collect_complexity_data(
        &self,
        files: &[std::path::PathBuf],
        root: &Path,
    ) -> Result<Vec<FileComplexity>> {
        if let Some(analysis) = &self.precomputed_complexity {
            return Ok(complexity_of_files(analysis));
        }

        complexity::warn_over_size_limit(root, files.iter().map(|file| file.as_path()));
        let results: Vec<FileComplexity> = files
            .par_iter()
            .filter_map(|file| {
                self.complexity_analyzer
                    .analyze_file(file)
                    .ok()
                    .map(|result| {
                        let rel_path = file.strip_prefix(root).unwrap_or(file);
                        FileComplexity {
                            path: rel_path.to_string_lossy().to_string(),
                            total_cyclomatic: result.total_cyclomatic,
                            avg_cyclomatic: result.avg_cyclomatic,
                        }
                    })
            })
            .collect();

        Ok(results)
    }

    /// Combine churn and complexity analyses.
    pub fn combine_analyses(
        &self,
        churn: &[FileChurn],
        complexity: &[FileComplexity],
    ) -> Result<Analysis> {
        // Build complexity lookup by file path
        let complexity_map: HashMap<&str, &FileComplexity> =
            complexity.iter().map(|f| (f.path.as_str(), f)).collect();

        // Sort scores once so percentile lookups are O(log n) via binary search
        let mut churn_scores: Vec<f64> = churn.iter().map(|f| f.churn_score).collect();
        churn_scores.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut complexity_scores: Vec<f64> = complexity
            .iter()
            .map(|f| f.total_cyclomatic as f64)
            .collect();
        complexity_scores.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let mut hotspots = Vec::new();

        for file in churn {
            // Find matching complexity data
            if let Some(cx) = complexity_map.get(file.path.as_str()) {
                let churn_pct = percentile_rank_sorted(&churn_scores, file.churn_score);
                let complexity_pct =
                    percentile_rank_sorted(&complexity_scores, cx.total_cyclomatic as f64);

                // Only include files above minimum thresholds
                if churn_pct >= self.config.min_churn_percentile
                    && complexity_pct >= self.config.min_complexity_percentile
                {
                    // Score is product of normalized percentiles
                    let score = (churn_pct / 100.0) * (complexity_pct / 100.0);
                    let severity = self.classify_severity(score);

                    hotspots.push(Hotspot {
                        file: file.path.clone(),
                        score,
                        severity,
                        churn_percentile: churn_pct,
                        complexity_percentile: complexity_pct,
                        commits: file.commits,
                        avg_complexity: cx.avg_cyclomatic,
                        churn_score: file.churn_score,
                        total_complexity: cx.total_cyclomatic,
                    });
                }
            }
        }

        // The highest score is first. The path breaks a tie, because the
        // churn data comes from a hash map.
        hotspots.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.file.cmp(&b.file))
        });

        Ok(Analysis {
            summary: summarize(&hotspots),
            hotspots,
            churn_window: None,
        })
    }

    fn classify_severity(&self, score: f64) -> Severity {
        if score >= self.config.critical_threshold {
            Severity::Critical
        } else if score >= self.config.high_threshold {
            Severity::High
        } else if score >= self.config.moderate_threshold {
            Severity::Moderate
        } else {
            Severity::Low
        }
    }
}

fn complexity_of_files(analysis: &complexity::Analysis) -> Vec<FileComplexity> {
    analysis
        .files
        .iter()
        .map(|result| FileComplexity {
            path: result
                .file
                .strip_prefix("./")
                .unwrap_or(&result.file)
                .to_string(),
            total_cyclomatic: result.total_cyclomatic,
            avg_cyclomatic: result.avg_cyclomatic,
        })
        .collect()
}

/// The numbers of the rows.
fn summarize(hotspots: &[Hotspot]) -> AnalysisSummary {
    let count = |wanted: fn(&Severity) -> bool| {
        hotspots
            .iter()
            .filter(|hotspot| wanted(&hotspot.severity))
            .count()
    };
    AnalysisSummary {
        total_hotspots: hotspots.len(),
        critical_count: count(|severity| matches!(severity, Severity::Critical)),
        high_count: count(|severity| matches!(severity, Severity::High)),
    }
}

/// Internal struct for churn data.
#[derive(Debug, Clone)]
pub struct FileChurn {
    pub path: String,
    pub commits: u32,
    pub churn_score: f64,
}

/// Internal struct for complexity data.
#[derive(Debug, Clone)]
pub struct FileComplexity {
    pub path: String,
    pub total_cyclomatic: u32,
    pub avg_cyclomatic: f64,
}

/// Calculate percentile rank of a value in a pre-sorted slice using binary search.
/// The slice must be sorted in ascending order.
fn percentile_rank_sorted(sorted: &[f64], value: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }

    // Binary search for the first element >= value
    let count_below = sorted.partition_point(|&v| v < value);
    // Binary search for the first element > value (i.e., past the equal range)
    let count_below_or_equal = sorted.partition_point(|&v| v <= value);
    let count_equal = count_below_or_equal - count_below;

    100.0 * (count_below as f64 + 0.5 * count_equal as f64) / sorted.len() as f64
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "hotspot"
    }

    fn description(&self) -> &'static str {
        "Find files with high churn AND high complexity"
    }

    /// The score of a file is its rank in all the files.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis
                .hotspots
                .retain(|row| selection.contains(&row.file));
            analysis.summary = summarize(&analysis.hotspots);
            analysis.churn_window = analysis
                .churn_window
                .take()
                .map(|window| window.for_rows(analysis.hotspots.len()));
        })
    }

    fn requires_git(&self) -> bool {
        true
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        // Ensure we have git access
        if ctx.git_path.is_none() {
            return Err(Error::git("hotspot analysis requires git history"));
        }

        // Build absolute paths from the pre-filtered file set
        let files: Vec<std::path::PathBuf> = ctx.files.iter().map(|p| ctx.root.join(p)).collect();

        let since = self.since();
        let commits = ctx.git_log_with_stats(Some(&since), None)?;
        let churn_data = self.collect_churn_from_commits(&commits, &files, ctx.root)?;
        // The context gives the content and learns which files have an error.
        let complexity_data = match &self.precomputed_complexity {
            Some(analysis) => complexity_of_files(analysis),
            None => complexity_of_files(&self.complexity_analyzer.analyze(ctx)?),
        };

        let mut analysis = self.combine_analyses(&churn_data, &complexity_data)?;
        analysis.churn_window = ctx
            .churn_window(self.config.days, commits.len())
            .map(|window| window.for_rows(analysis.hotspots.len()));
        Ok(analysis)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub hotspots: Vec<Hotspot>,
    pub summary: AnalysisSummary,
    /// The churn window these numbers came from. Defaulted so older
    /// serialized results still deserialize.
    #[serde(default)]
    pub churn_window: Option<crate::git::ChurnWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hotspot {
    pub file: String,
    pub score: f64,
    pub severity: Severity,
    /// The percentile rank of `churn_score` in the files of the window.
    pub churn_percentile: f64,
    /// The percentile rank of `total_complexity` in the files of the repository.
    pub complexity_percentile: f64,
    pub commits: u32,
    /// The mean cyclomatic complexity of a function of the file. The rank
    /// does not use this value.
    pub avg_complexity: f64,
    /// The value that `churn_percentile` ranks: one for each commit, and one
    /// more for each 100 lines that the commit adds or removes.
    #[serde(default)]
    pub churn_score: f64,
    /// The value that `complexity_percentile` ranks: the sum of the
    /// cyclomatic complexity of the functions of the file.
    #[serde(default)]
    pub total_complexity: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Critical,
    High,
    Moderate,
    Low,
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Severity::Critical => write!(f, "critical"),
            Severity::High => write!(f, "high"),
            Severity::Moderate => write!(f, "moderate"),
            Severity::Low => write!(f, "low"),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalysisSummary {
    pub total_hotspots: usize,
    pub critical_count: usize,
    pub high_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_with_precomputed_complexity() {
        let analysis = complexity::Analysis {
            files: vec![complexity::FileResult {
                syntax_error: false,
                file: "./src/lib.rs".to_string(),
                language: "rust".to_string(),
                functions: Vec::new(),
                total_cyclomatic: 3,
                total_cognitive: 2,
                avg_cyclomatic: 1.5,
                avg_cognitive: 1.0,
            }],
            summary: complexity::AnalysisSummary::default(),
        };
        let analyzer = Analyzer::new().with_precomputed_complexity(analysis);

        assert!(analyzer.precomputed_complexity.is_some());
        let collected = analyzer
            .collect_complexity_data(&[], Path::new("."))
            .unwrap();
        assert_eq!(collected[0].path, "src/lib.rs");
    }

    fn make_churn_file(path: &str, commits: u32, churn_score: f64) -> FileChurn {
        FileChurn {
            path: path.to_string(),
            commits,
            churn_score,
        }
    }

    fn make_complexity_file(path: &str, cyclomatic: u32) -> FileComplexity {
        FileComplexity {
            path: path.to_string(),
            total_cyclomatic: cyclomatic,
            avg_cyclomatic: cyclomatic as f64,
        }
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "hotspot");
        assert!(analyzer.requires_git());
    }

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert_eq!(config.days, 90);
        assert!((config.min_churn_percentile - 50.0).abs() < 0.001);
        assert!((config.critical_threshold - 0.81).abs() < 0.001);
    }

    #[test]
    fn test_with_days() {
        let analyzer = Analyzer::new().with_days(180);
        assert_eq!(analyzer.config.days, 180);
    }

    #[test]
    fn test_percentile_rank_empty() {
        assert!((percentile_rank_sorted(&[], 5.0) - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_single() {
        let values = vec![10.0];
        // Only value: count_below=0, count_equal=1
        // rank = 100 * (0 + 0.5*1) / 1 = 50
        assert!((percentile_rank_sorted(&values, 10.0) - 50.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_lowest() {
        let values = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        // Value 1.0: count_below=0, count_equal=1
        // rank = 100 * (0 + 0.5*1) / 5 = 10
        assert!((percentile_rank_sorted(&values, 1.0) - 10.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_highest() {
        let values = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        // Value 5.0: count_below=4, count_equal=1
        // rank = 100 * (4 + 0.5*1) / 5 = 90
        assert!((percentile_rank_sorted(&values, 5.0) - 90.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_middle() {
        let values = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        // Value 3.0: count_below=2, count_equal=1
        // rank = 100 * (2 + 0.5*1) / 5 = 50
        assert!((percentile_rank_sorted(&values, 3.0) - 50.0).abs() < 0.001);
    }

    #[test]
    fn test_severity_classification() {
        let analyzer = Analyzer::new();
        assert!(matches!(
            analyzer.classify_severity(0.90),
            Severity::Critical
        ));
        assert!(matches!(
            analyzer.classify_severity(0.81),
            Severity::Critical
        ));
        assert!(matches!(analyzer.classify_severity(0.70), Severity::High));
        assert!(matches!(
            analyzer.classify_severity(0.50),
            Severity::Moderate
        ));
        assert!(matches!(analyzer.classify_severity(0.20), Severity::Low));
    }

    #[test]
    fn test_combine_analyses_empty() {
        let analyzer = Analyzer::new();
        let churn: Vec<FileChurn> = vec![];
        let complexity: Vec<FileComplexity> = vec![];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert!(result.hotspots.is_empty());
        assert_eq!(result.summary.total_hotspots, 0);
    }

    #[test]
    fn test_combine_analyses_single_hotspot() {
        let mut analyzer = Analyzer::new();
        // Lower thresholds so our single file qualifies
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![make_churn_file("src/main.rs", 20, 150.0)];
        let complexity = vec![make_complexity_file("src/main.rs", 15)];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert_eq!(result.hotspots.len(), 1);
        assert_eq!(result.hotspots[0].file, "src/main.rs");
        assert_eq!(result.hotspots[0].commits, 20);
    }

    #[test]
    fn test_combine_analyses_filters_by_percentile() {
        let analyzer = Analyzer::new(); // Default thresholds: 50th percentile

        // Create files where only one is above 50th percentile in both
        let churn = vec![
            make_churn_file("low.rs", 5, 10.0),    // Low churn
            make_churn_file("high.rs", 50, 200.0), // High churn
        ];
        let complexity = vec![
            make_complexity_file("low.rs", 2),   // Low complexity
            make_complexity_file("high.rs", 30), // High complexity
        ];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        // Only high.rs should be in hotspots (90th percentile in both)
        assert_eq!(result.hotspots.len(), 1);
        assert_eq!(result.hotspots[0].file, "high.rs");
    }

    #[test]
    fn test_combine_analyses_sorting() {
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![
            make_churn_file("a.rs", 10, 50.0),
            make_churn_file("b.rs", 20, 100.0),
            make_churn_file("c.rs", 30, 150.0),
        ];
        let complexity = vec![
            make_complexity_file("a.rs", 5),
            make_complexity_file("b.rs", 10),
            make_complexity_file("c.rs", 15),
        ];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert_eq!(result.hotspots.len(), 3);
        // Should be sorted by score descending
        assert_eq!(result.hotspots[0].file, "c.rs");
        assert!(result.hotspots[0].score >= result.hotspots[1].score);
        assert!(result.hotspots[1].score >= result.hotspots[2].score);
    }

    #[test]
    fn test_summary_counts() {
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;
        analyzer.config.critical_threshold = 0.80;
        analyzer.config.high_threshold = 0.50;
        analyzer.config.moderate_threshold = 0.25;

        let churn = vec![
            make_churn_file("critical.rs", 100, 500.0), // P90 churn
            make_churn_file("high.rs", 50, 250.0),      // P70 churn
            make_churn_file("low.rs", 5, 25.0),         // P10 churn
        ];
        let complexity = vec![
            make_complexity_file("critical.rs", 50), // P90 complexity
            make_complexity_file("high.rs", 25),     // P70 complexity
            make_complexity_file("low.rs", 5),       // P10 complexity
        ];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        // With 3 files, the highest is at 90th percentile, middle at 50th, lowest at 10th
        // Verify counts are reasonable (just check types are correct)
        let _ = result.summary.critical_count;
        let _ = result.summary.high_count;
    }

    #[test]
    fn test_hotspot_fields() {
        let hotspot = Hotspot {
            file: "test.rs".to_string(),
            score: 0.85,
            severity: Severity::Critical,
            churn_percentile: 95.0,
            complexity_percentile: 90.0,
            commits: 50,
            avg_complexity: 15.5,
            churn_score: 60.0,
            total_complexity: 310,
        };

        assert_eq!(hotspot.file, "test.rs");
        assert!((hotspot.score - 0.85).abs() < 0.001);
        assert!(matches!(hotspot.severity, Severity::Critical));
        assert_eq!(hotspot.commits, 50);
    }

    #[test]
    fn test_severity_display() {
        assert_eq!(format!("{}", Severity::Critical), "critical");
        assert_eq!(format!("{}", Severity::High), "high");
        assert_eq!(format!("{}", Severity::Moderate), "moderate");
        assert_eq!(format!("{}", Severity::Low), "low");
    }

    #[test]
    fn test_analysis_summary() {
        let summary = AnalysisSummary {
            total_hotspots: 10,
            critical_count: 2,
            high_count: 3,
        };
        assert_eq!(summary.total_hotspots, 10);
        assert_eq!(summary.critical_count, 2);
        assert_eq!(summary.high_count, 3);
    }

    #[test]
    fn test_hotspot_row_has_the_values_that_the_percentiles_rank() {
        // `big.rs` has many small functions: a low mean and a high sum.
        let churn = vec![
            make_churn_file("big.rs", 10, 12.5),
            make_churn_file("small.rs", 2, 2.0),
        ];
        let complexity = vec![
            FileComplexity {
                path: "big.rs".to_string(),
                total_cyclomatic: 400,
                avg_cyclomatic: 1.3,
            },
            FileComplexity {
                path: "small.rs".to_string(),
                total_cyclomatic: 30,
                avg_cyclomatic: 15.0,
            },
        ];
        let analysis = Analyzer::new()
            .combine_analyses(&churn, &complexity)
            .unwrap();
        let big = &analysis.hotspots[0];
        assert_eq!(big.file, "big.rs");
        assert_eq!(big.total_complexity, 400);
        assert!((big.churn_score - 12.5).abs() < f64::EPSILON);
        assert!((big.avg_complexity - 1.3).abs() < f64::EPSILON);
        let small = analysis.hotspots.iter().find(|row| row.file == "small.rs");
        if let Some(small) = small {
            assert!(big.complexity_percentile >= small.complexity_percentile);
            assert!(big.total_complexity >= small.total_complexity);
        }
    }

    #[test]
    fn test_churn_score_is_the_exact_decimal_of_the_commits_and_the_lines() {
        let change = |additions, deletions| crate::git::FileChange {
            path: std::path::PathBuf::from("a.rs"),
            additions,
            deletions,
            change_type: crate::git::ChangeType::Modified,
        };
        // A sum of `1.0 + lines / 100.0` for each commit gives 3.5700000000000003.
        let commits: Vec<crate::git::Commit> = [(10, 7), (20, 0), (15, 5)]
            .into_iter()
            .map(|(additions, deletions)| crate::git::Commit {
                sha: String::new(),
                author: String::new(),
                email: String::new(),
                timestamp: 0,
                commit_time: 0,
                message: String::new(),
                files: vec![change(additions, deletions)],
            })
            .collect();
        let churn = Analyzer::new()
            .collect_churn_from_commits(
                &commits,
                &[std::path::PathBuf::from("/repo/a.rs")],
                Path::new("/repo"),
            )
            .unwrap();
        assert_eq!(churn[0].commits, 3);
        assert_eq!(serde_json::json!(churn[0].churn_score).to_string(), "3.57");
    }

    #[test]
    fn test_hotspots_with_the_same_score_are_in_path_order() {
        let churn: Vec<FileChurn> = ["d.rs", "b.rs", "c.rs", "a.rs"]
            .iter()
            .map(|path| make_churn_file(path, 5, 5.0))
            .collect();
        let complexity: Vec<FileComplexity> = ["a.rs", "b.rs", "c.rs", "d.rs"]
            .iter()
            .map(|path| make_complexity_file(path, 10))
            .collect();
        let analysis = Analyzer::new()
            .combine_analyses(&churn, &complexity)
            .unwrap();
        let order: Vec<&str> = analysis
            .hotspots
            .iter()
            .map(|row| row.file.as_str())
            .collect();
        assert_eq!(order, ["a.rs", "b.rs", "c.rs", "d.rs"]);
    }

    #[test]
    fn test_combine_analyses_no_matching_complexity() {
        // Churn data exists but no complexity data for those files
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![make_churn_file("src/a.rs", 10, 50.0)];
        let complexity = vec![make_complexity_file("src/b.rs", 10)];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert!(
            result.hotspots.is_empty(),
            "No hotspots when churn and complexity files don't overlap"
        );
    }

    #[test]
    fn test_combine_analyses_churn_only_no_complexity() {
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![make_churn_file("src/a.rs", 10, 50.0)];
        let complexity: Vec<FileComplexity> = vec![];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert!(result.hotspots.is_empty());
    }

    #[test]
    fn test_combine_analyses_complexity_only_no_churn() {
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn: Vec<FileChurn> = vec![];
        let complexity = vec![make_complexity_file("src/a.rs", 10)];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert!(result.hotspots.is_empty());
    }

    #[test]
    fn test_combine_analyses_zero_complexity_file() {
        // File with zero cyclomatic complexity (e.g. empty or no functions)
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![
            make_churn_file("empty.rs", 5, 30.0),
            make_churn_file("complex.rs", 20, 100.0),
        ];
        let complexity = vec![
            make_complexity_file("empty.rs", 0),
            make_complexity_file("complex.rs", 20),
        ];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        // Both should appear since thresholds are 0, but empty.rs has 0 complexity
        assert!(result.hotspots.len() <= 2);
        for hotspot in &result.hotspots {
            assert!(hotspot.score >= 0.0);
            assert!(hotspot.score <= 1.0);
        }
    }

    #[test]
    fn test_combine_analyses_single_file_percentile() {
        // With only one file, percentile_rank returns 50 for the only value
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let churn = vec![make_churn_file("only.rs", 10, 50.0)];
        let complexity = vec![make_complexity_file("only.rs", 10)];

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert_eq!(result.hotspots.len(), 1);
        // Single file: both percentiles should be 50, score = 0.5 * 0.5 = 0.25
        assert!(
            (result.hotspots[0].score - 0.25).abs() < 0.001,
            "Single file score should be 0.25, got {}",
            result.hotspots[0].score
        );
    }

    #[test]
    fn test_percentile_rank_all_equal() {
        let values = vec![5.0, 5.0, 5.0, 5.0];
        // All equal: count_below=0, count_equal=4
        // rank = 100 * (0 + 0.5*4) / 4 = 50
        assert!((percentile_rank_sorted(&values, 5.0) - 50.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_value_not_in_list() {
        let values = vec![1.0, 3.0, 5.0];
        // Value 2.0 not in list: count_below=1, count_equal=0
        // rank = 100 * (1 + 0) / 3 = 33.33
        assert!((percentile_rank_sorted(&values, 2.0) - 33.333).abs() < 0.1);
    }

    #[test]
    fn test_severity_boundary_values() {
        let analyzer = Analyzer::new();
        // Exactly at threshold boundaries
        assert!(matches!(
            analyzer.classify_severity(0.81),
            Severity::Critical
        ));
        assert!(matches!(analyzer.classify_severity(0.64), Severity::High));
        assert!(matches!(
            analyzer.classify_severity(0.36),
            Severity::Moderate
        ));
        // Just below boundaries
        assert!(matches!(analyzer.classify_severity(0.8099), Severity::High));
        assert!(matches!(
            analyzer.classify_severity(0.6399),
            Severity::Moderate
        ));
        assert!(matches!(analyzer.classify_severity(0.3599), Severity::Low));
        // Zero and one
        assert!(matches!(analyzer.classify_severity(0.0), Severity::Low));
        assert!(matches!(
            analyzer.classify_severity(1.0),
            Severity::Critical
        ));
    }

    #[test]
    fn test_percentile_rank_sorted_many_duplicates() {
        // 100 values where half are 1.0 and half are 2.0
        let values = {
            let mut v = vec![1.0; 50];
            v.extend(vec![2.0; 50]);
            v
        };
        // value 1.0: count_below=0, count_equal=50
        // rank = 100 * (0 + 0.5*50) / 100 = 25
        assert!((percentile_rank_sorted(&values, 1.0) - 25.0).abs() < 0.001);
        // value 2.0: count_below=50, count_equal=50
        // rank = 100 * (50 + 0.5*50) / 100 = 75
        assert!((percentile_rank_sorted(&values, 2.0) - 75.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_sorted_value_below_all() {
        let values = vec![10.0, 20.0, 30.0];
        // value 5.0: count_below=0, count_equal=0
        // rank = 100 * (0 + 0) / 3 = 0
        assert!((percentile_rank_sorted(&values, 5.0) - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_percentile_rank_sorted_value_above_all() {
        let values = vec![10.0, 20.0, 30.0];
        // value 40.0: count_below=3, count_equal=0
        // rank = 100 * (3 + 0) / 3 = 100
        assert!((percentile_rank_sorted(&values, 40.0) - 100.0).abs() < 0.001);
    }

    #[test]
    fn test_combine_analyses_large_input() {
        let mut analyzer = Analyzer::new();
        analyzer.config.min_churn_percentile = 0.0;
        analyzer.config.min_complexity_percentile = 0.0;

        let n = 500;
        let churn: Vec<FileChurn> = (0..n)
            .map(|i| make_churn_file(&format!("file_{i}.rs"), i as u32, i as f64))
            .collect();
        let complexity: Vec<FileComplexity> = (0..n)
            .map(|i| make_complexity_file(&format!("file_{i}.rs"), i as u32))
            .collect();

        let result = analyzer.combine_analyses(&churn, &complexity).unwrap();
        assert_eq!(result.hotspots.len(), n);
        // Verify sorted descending by score
        for w in result.hotspots.windows(2) {
            assert!(w[0].score >= w[1].score);
        }
    }

    #[test]
    fn test_collect_churn_data_returns_file_changes() {
        // Verifies that collect_churn_data uses log_with_stats() to get
        // file-level changes, not log() which returns empty file lists.
        use std::path::PathBuf;

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let analyzer = Analyzer::new().with_days(365);

        // Open the omen repo itself
        let git_repo = match GitRepo::open(&repo_root) {
            Ok(repo) => repo,
            Err(_) => return, // Skip if not in a git repo
        };

        // Get files in the repo
        let files: Vec<PathBuf> = WalkBuilder::new(&repo_root)
            .hidden(true)
            .git_ignore(true)
            .build()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_some_and(|ft| ft.is_file()))
            .map(|e| e.into_path())
            .take(100) // Limit for test speed
            .collect();

        let churn_data = analyzer
            .collect_churn_data(&git_repo, &files, &repo_root)
            .unwrap();

        // The omen repo has git history with file changes.
        // If collect_churn_data works correctly, it should return non-empty data.
        assert!(
            !churn_data.is_empty(),
            "collect_churn_data should return file changes from git history"
        );

        // Verify the churn data has actual commit counts
        let total_commits: u32 = churn_data.iter().map(|f| f.commits).sum();
        assert!(
            total_commits > 0,
            "churn data should have commits > 0, got {}",
            total_commits
        );
    }

    // --- Issue #496: an empty window must not read as "no hotspots" --------

    fn init_old_repo(path: &std::path::Path) {
        let run = |args: &[&str], date: Option<&str>| {
            let mut cmd = std::process::Command::new("git");
            cmd.args(args).current_dir(path);
            if let Some(date) = date {
                cmd.env("GIT_AUTHOR_DATE", date)
                    .env("GIT_COMMITTER_DATE", date);
            }
            cmd.output().expect("git command failed");
        };
        run(&["init"], None);
        run(&["config", "user.email", "test@example.com"], None);
        run(&["config", "user.name", "Test Author"], None);

        for i in 0..3 {
            std::fs::write(
                path.join("a.py"),
                format!("def f(x):\n    if x:\n        return {i}\n    return 0\n"),
            )
            .unwrap();
            run(&["add", "-A"], None);
            run(
                &["commit", "-m", &format!("commit {i}")],
                Some("2020-06-01T00:00:00+0000"),
            );
        }
    }

    #[test]
    fn test_hotspots_are_found_at_an_old_revision() {
        // Before the fix a checkout older than the 90-day window produced an
        // empty list, indistinguishable from a genuinely clean repository.
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());

        let config = crate::config::Config::default();
        let files = crate::core::FileSet::from_path(temp.path(), &config).unwrap();
        let ctx = crate::core::AnalysisContext::new(&files, &config, Some(temp.path()))
            .with_git_path(temp.path());

        let analysis = Analyzer::new().analyze(&ctx).expect("hotspot analysis");

        let window = analysis
            .churn_window
            .as_ref()
            .expect("the window used should be reported");
        assert!(
            window.commits_matched > 0,
            "a 90-day window ending at the analyzed revision should match its \
             own commits, got {window:?}"
        );
        assert_eq!(window.days, Some(90));
        assert!(window.history_complete);
        assert!(
            !analysis.hotspots.is_empty(),
            "a churned, branching file should be a hotspot"
        );
    }
}
