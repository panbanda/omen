//! Code ownership and bus factor analysis.
//!
//! Analyzes git blame data to determine code ownership concentration
//! and calculate bus factor (minimum contributors needed to cover 50%
//! of the codebase).
//!
//! # References
//!
//! - Bird, C., Nagappan, N., Murphy, B., Gall, H., Devanbu, P. (2011)
//!   "Don't Touch My Code! Examining the Effects of Ownership on Software Quality"
//!   FSE 2011
//! - Avelino, G., Passos, L., Hora, A., Valente, M.T. (2016)
//!   "A Novel Approach for Estimating Truck Factors", ICPC 2016
//!
//! # Thresholds
//!
//! Concentration thresholds (0.8 high, 0.6 medium) are heuristics commonly
//! used in practice. The 50% threshold for bus factor is standard.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use ignore::WalkBuilder;
use jiff::Timestamp;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::core::{rfc3339, AnalysisContext, Analyzer as AnalyzerTrait, Error, Result};
use crate::git::{Blamer, GitRepo};

/// Default threshold for considering a contributor "significant" (5%).
pub const SIGNIFICANT_CONTRIBUTOR_THRESHOLD: f64 = 5.0;

/// High concentration threshold (single owner has > 80%).
pub const HIGH_CONCENTRATION_THRESHOLD: f64 = 0.8;

/// Medium concentration threshold (> 60%).
pub const MEDIUM_CONCENTRATION_THRESHOLD: f64 = 0.6;

/// Ownership analyzer configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Minimum lines for a file to be analyzed.
    pub min_lines: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { min_lines: 1 }
    }
}

/// Ownership analyzer.
pub struct Analyzer {
    config: Config,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// Creates a new ownership analyzer with default config.
    pub fn new() -> Self {
        Self {
            config: Config::default(),
        }
    }

    /// Creates a new analyzer with the specified config.
    pub fn with_config(config: Config) -> Self {
        Self { config }
    }

    /// Analyzes ownership in a repository.
    pub fn analyze_repo(&self, repo_path: &Path) -> Result<Analysis> {
        crate::git::check_git_program()?;
        let git_repo = GitRepo::open(repo_path)?;
        let blamer = git_repo.blamer()?;

        // Collect all files
        let files = self.collect_files(repo_path)?;

        // Analyze each file
        let mut file_ownerships = Vec::new();
        let mut all_contributors: HashMap<String, u32> = HashMap::new();

        let mut before_boundary = Vec::new();
        let mut files_without_blame = 0;
        for file in &files {
            let file = file.strip_prefix(repo_path).unwrap_or(file);
            match self.analyze_file(&blamer, file) {
                Ok(FileBlame::Owned(ownership)) => {
                    // Aggregate contributor lines across all files
                    for contributor in &ownership.contributors {
                        *all_contributors
                            .entry(contributor.name.clone())
                            .or_insert(0) += contributor.lines_owned;
                    }
                    file_ownerships.push(ownership);
                }
                Ok(FileBlame::BeforeBoundary(lines)) => before_boundary.push(lines),
                Ok(FileBlame::NoData) => {}
                Err(error) => {
                    warn_without_blame(file, &error);
                    files_without_blame += 1;
                }
            }
        }

        Ok(build_analysis(
            file_ownerships,
            &all_contributors,
            &before_boundary,
            files_without_blame,
            !git_repo.is_shallow(),
        ))
    }

    /// Collects all files in a repository.
    fn collect_files(&self, root: &Path) -> Result<Vec<std::path::PathBuf>> {
        let mut files = Vec::new();
        for entry in WalkBuilder::new(root).hidden(false).build() {
            let entry = entry.map_err(|e| Error::analysis(e.to_string()))?;
            if entry.file_type().is_some_and(|t| t.is_file()) {
                files.push(entry.into_path());
            }
        }
        Ok(files)
    }

    /// Analyzes ownership for a single file.
    fn analyze_file(&self, blamer: &Blamer, file: &Path) -> Result<FileBlame> {
        let Some(blame_info) = blamer.blame(file)? else {
            return Ok(FileBlame::NoData);
        };

        let total_lines = blame_info.total_lines as usize;
        if total_lines < self.config.min_lines {
            return Ok(FileBlame::NoData);
        }

        // Build contributors from blame info
        let contributors: Vec<Contributor> = blame_info
            .authors
            .iter()
            .map(|(name, stats)| Contributor {
                name: name.clone(),
                email: String::new(), // Not available in current BlameInfo
                lines_owned: stats.lines,
                percentage: stats.percentage,
            })
            .collect();

        // Handle empty contributors (no blame data)
        if contributors.is_empty() {
            return Ok(if blame_info.boundary_lines > 0 {
                FileBlame::BeforeBoundary(blame_info.boundary_lines)
            } else {
                FileBlame::NoData
            });
        }

        // The name breaks a tie, because the contributors come from a hash map.
        let mut sorted_contributors = contributors.clone();
        sorted_contributors.sort_by(|left, right| {
            right
                .lines_owned
                .cmp(&left.lines_owned)
                .then_with(|| left.name.cmp(&right.name))
        });

        let primary_owner = sorted_contributors
            .first()
            .map(|c| c.name.clone())
            .unwrap_or_default();

        let ownership_percent = sorted_contributors
            .first()
            .map(|c| c.percentage)
            .unwrap_or(0.0);

        let concentration = calculate_concentration(&sorted_contributors);
        let is_silo = sorted_contributors.len() == 1;

        let risk_level = classify_risk(concentration, sorted_contributors.len());

        Ok(FileBlame::Owned(FileOwnership {
            file: file.to_string_lossy().to_string(),
            primary_owner,
            ownership_percent,
            concentration,
            total_lines: total_lines as u32,
            unattributed_lines: blame_info.boundary_lines,
            contributors: sorted_contributors,
            is_silo,
            risk_level,
        }))
    }
}

/// What the blame of one file gives.
enum FileBlame {
    Owned(FileOwnership),
    /// Each line of the file is older than the boundary of a shallow clone.
    /// The value is the number of lines.
    BeforeBoundary(u32),
    /// `HEAD` does not have the file, or the file is too small.
    NoData,
}

fn warn_without_blame(file: &Path, error: &Error) {
    tracing::warn!(file = %file.display(), %error, "Git gave no blame for the file");
}

/// The note of a result that comes from a shallow clone.
pub const SHALLOW_HISTORY_NOTE: &str = "The clone is shallow. Git gives each line that is older \
    than the boundary commit to that commit, thus the author of such a line is not known. \
    The shares use only the lines that changed after the boundary. \
    Run `git fetch --unshallow` to get the full history.";

/// Puts the file with the highest concentration first. Of two files with the
/// same concentration, the one with more lines is first, because more code
/// depends on one person. The path breaks a tie.
fn rank_files(files: &mut [FileOwnership]) {
    files.sort_by(|left, right| {
        right
            .concentration
            .total_cmp(&left.concentration)
            .then_with(|| right.total_lines.cmp(&left.total_lines))
            .then_with(|| left.file.cmp(&right.file))
    });
}

fn build_analysis(
    mut files: Vec<FileOwnership>,
    all_contributors: &HashMap<String, u32>,
    before_boundary: &[u32],
    files_without_blame: usize,
    history_complete: bool,
) -> Analysis {
    rank_files(&mut files);
    let mut summary = calculate_summary(&files, all_contributors);
    summary.files_without_history = before_boundary.len();
    summary.files_without_blame = files_without_blame;
    summary.unattributed_lines = before_boundary
        .iter()
        .map(|lines| u64::from(*lines))
        .chain(files.iter().map(|file| u64::from(file.unattributed_lines)))
        .sum();
    Analysis {
        generated_at: rfc3339(Timestamp::now()),
        files,
        summary,
        history_complete,
        history_note: (!history_complete).then(|| SHALLOW_HISTORY_NOTE.to_string()),
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "ownership"
    }

    fn description(&self) -> &'static str {
        "Analyze knowledge concentration and team risk"
    }

    fn requires_git(&self) -> bool {
        true
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let git_repo = ctx
            .open_git()?
            .ok_or_else(|| Error::git("Ownership analysis requires git history"))?;
        crate::git::check_git_program()?;
        let blamer = git_repo.blamer()?;

        // Use ctx.files (already filtered to source files) instead of walking all files
        let files: Vec<_> = ctx.files.iter().collect();
        let total_files = files.len();

        // Progress tracking
        let progress_counter = AtomicUsize::new(0);

        // Phase 1: Parallel blame operations (the expensive part)
        let blames: Vec<Result<FileBlame>> = files
            .par_iter()
            .map(|file| {
                // Update progress
                let current = progress_counter.fetch_add(1, Ordering::Relaxed);
                if current.is_multiple_of(100) {
                    ctx.report_progress(current, total_files);
                }

                let blame = self.analyze_file(&blamer, file);
                if let Err(error) = &blame {
                    warn_without_blame(file, error);
                }
                blame
            })
            .collect();
        let mut file_ownerships = Vec::new();
        let mut before_boundary = Vec::new();
        let mut files_without_blame = 0;
        for blame in blames {
            match blame {
                Ok(FileBlame::Owned(ownership)) => file_ownerships.push(ownership),
                Ok(FileBlame::BeforeBoundary(lines)) => before_boundary.push(lines),
                Ok(FileBlame::NoData) => {}
                Err(_) => files_without_blame += 1,
            }
        }

        // Phase 2: Sequential aggregation (fast, O(n))
        let mut all_contributors: HashMap<String, u32> = HashMap::new();
        for ownership in &file_ownerships {
            for contributor in &ownership.contributors {
                *all_contributors
                    .entry(contributor.name.clone())
                    .or_insert(0) += contributor.lines_owned;
            }
        }

        Ok(build_analysis(
            file_ownerships,
            &all_contributors,
            &before_boundary,
            files_without_blame,
            !git_repo.is_shallow(),
        ))
    }
}

/// Calculates ownership concentration (0-1).
/// Uses the primary owner's percentage as concentration.
pub fn calculate_concentration(contributors: &[Contributor]) -> f64 {
    if contributors.is_empty() {
        return 0.0;
    }
    if contributors.len() == 1 {
        return 1.0; // Single owner = maximum concentration
    }

    // Find max percentage
    let max_pct = contributors
        .iter()
        .map(|c| c.percentage)
        .fold(0.0, f64::max);

    max_pct / 100.0
}

/// Classifies risk level based on concentration and contributor count.
fn classify_risk(concentration: f64, contributor_count: usize) -> RiskLevel {
    // High risk: single contributor OR very high concentration
    if contributor_count == 1 || concentration >= HIGH_CONCENTRATION_THRESHOLD {
        RiskLevel::High
    // Medium risk: moderate concentration OR very few contributors
    } else if concentration >= MEDIUM_CONCENTRATION_THRESHOLD || contributor_count <= 2 {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    }
}

/// Calculates bus factor - minimum contributors needed to cover 50% of codebase.
fn calculate_bus_factor(contributor_lines: &HashMap<String, u32>) -> usize {
    if contributor_lines.is_empty() {
        return 0;
    }

    let total: u64 = contributor_lines.values().copied().map(u64::from).sum();
    if total == 0 {
        return 0;
    }

    // Sort contributors by lines (descending)
    let mut sorted: Vec<_> = contributor_lines.iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(a.1));

    // Count how many needed to reach 50%
    let mut accumulated = 0u64;
    for (i, (_, lines)) in sorted.iter().enumerate() {
        accumulated += u64::from(**lines);
        if accumulated * 2 >= total {
            return i + 1;
        }
    }

    sorted.len()
}

/// Gets top N contributors by files owned (primary owner count).
fn get_top_contributors(files: &[FileOwnership], n: usize) -> Vec<TopContributor> {
    let mut owner_counts: HashMap<String, usize> = HashMap::new();
    for file in files {
        *owner_counts.entry(file.primary_owner.clone()).or_insert(0) += 1;
    }
    let mut sorted: Vec<_> = owner_counts.into_iter().collect();
    sorted.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    sorted
        .into_iter()
        .take(n)
        .map(|(name, count)| TopContributor {
            name,
            files_owned: count,
        })
        .collect()
}

/// Calculates summary statistics.
fn calculate_summary(files: &[FileOwnership], all_contributors: &HashMap<String, u32>) -> Summary {
    if files.is_empty() {
        return Summary::default();
    }

    let total_files = files.len();
    let silo_count = files.iter().filter(|f| f.is_silo).count();
    let high_risk_count = files
        .iter()
        .filter(|f| matches!(f.risk_level, RiskLevel::High))
        .count();

    let total_contributors: usize = files.iter().map(|f| f.contributors.len()).sum();
    let avg_contributors = total_contributors as f64 / files.len() as f64;

    let max_concentration = files.iter().map(|f| f.concentration).fold(0.0, f64::max);

    let bus_factor = calculate_bus_factor(all_contributors);
    let top_contributors = get_top_contributors(files, 5);

    Summary {
        total_files,
        bus_factor,
        silo_count,
        high_risk_count,
        avg_contributors,
        max_concentration,
        top_contributors,
        files_without_history: 0,
        files_without_blame: 0,
        unattributed_lines: 0,
    }
}

/// Ownership analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    /// When the analysis was generated.
    pub generated_at: String,
    /// Per-file ownership data. The file with the highest concentration is first.
    pub files: Vec<FileOwnership>,
    /// Summary statistics.
    pub summary: Summary,
    /// False for a shallow clone. See `history_note`.
    #[serde(default = "complete_history")]
    pub history_complete: bool,
    /// Present only when `history_complete` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_note: Option<String>,
}

fn complete_history() -> bool {
    true
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn is_no_file(value: &usize) -> bool {
    *value == 0
}

/// Ownership metrics for a single file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOwnership {
    /// File path.
    pub file: String,
    /// Primary owner (highest contributor).
    pub primary_owner: String,
    /// Ownership percentage of primary owner (0-100).
    pub ownership_percent: f64,
    /// Concentration score (0-1, higher = more concentrated).
    pub concentration: f64,
    /// Total lines in file.
    pub total_lines: u32,
    /// The lines that are older than the boundary of a shallow clone. Their
    /// author is not known, and the shares do not include them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unattributed_lines: u32,
    /// Contributors to the file.
    pub contributors: Vec<Contributor>,
    /// Whether file has only one contributor.
    pub is_silo: bool,
    /// Risk level based on concentration.
    pub risk_level: RiskLevel,
}

/// A contributor to a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Contributor {
    /// Contributor name.
    pub name: String,
    /// Contributor email.
    pub email: String,
    /// Lines owned by this contributor.
    pub lines_owned: u32,
    /// Percentage of file owned (0-100).
    pub percentage: f64,
}

/// Risk level for a file based on ownership concentration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskLevel {
    /// High risk: single owner or >80% concentration.
    High,
    /// Medium risk: >60% concentration or <=2 contributors.
    Medium,
    /// Low risk: well-distributed ownership.
    Low,
}

impl std::fmt::Display for RiskLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RiskLevel::High => write!(f, "high"),
            RiskLevel::Medium => write!(f, "medium"),
            RiskLevel::Low => write!(f, "low"),
        }
    }
}

/// A top contributor with file ownership count.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopContributor {
    pub name: String,
    pub files_owned: usize,
}

/// Aggregate statistics for ownership analysis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    /// Total files analyzed.
    pub total_files: usize,
    /// Bus factor (contributors needed for 50% coverage).
    pub bus_factor: usize,
    /// Number of files with single contributor.
    pub silo_count: usize,
    /// Number of high-risk files.
    pub high_risk_count: usize,
    /// Average contributors per file.
    pub avg_contributors: f64,
    /// Maximum concentration across all files.
    pub max_concentration: f64,
    /// Top contributors by files owned.
    pub top_contributors: Vec<TopContributor>,
    /// The files in which each line is older than the boundary of a shallow
    /// clone. They are not in `files`.
    #[serde(default)]
    pub files_without_history: usize,
    /// The files of `HEAD` for which git gave an error. They are not in
    /// `files`. The value is absent when there are none.
    #[serde(default, skip_serializing_if = "is_no_file")]
    pub files_without_blame: usize,
    /// The lines whose author is not known because of a shallow clone.
    #[serde(default)]
    pub unattributed_lines: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_default() {
        let config = Config::default();
        assert_eq!(config.min_lines, 1);
    }

    #[test]
    fn test_analyzer_creation() {
        let _analyzer = Analyzer::new();
    }

    #[test]
    fn test_concentration_empty() {
        assert_eq!(calculate_concentration(&[]), 0.0);
    }

    #[test]
    fn test_concentration_single() {
        let contributors = vec![Contributor {
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
            lines_owned: 100,
            percentage: 100.0,
        }];
        assert_eq!(calculate_concentration(&contributors), 1.0);
    }

    #[test]
    fn test_concentration_multiple() {
        let contributors = vec![
            Contributor {
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
                lines_owned: 80,
                percentage: 80.0,
            },
            Contributor {
                name: "Bob".to_string(),
                email: "bob@example.com".to_string(),
                lines_owned: 20,
                percentage: 20.0,
            },
        ];
        assert!((calculate_concentration(&contributors) - 0.8).abs() < 0.001);
    }

    #[test]
    fn test_concentration_even_split() {
        let contributors = vec![
            Contributor {
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
                lines_owned: 50,
                percentage: 50.0,
            },
            Contributor {
                name: "Bob".to_string(),
                email: "bob@example.com".to_string(),
                lines_owned: 50,
                percentage: 50.0,
            },
        ];
        assert!((calculate_concentration(&contributors) - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_risk_level_single_contributor() {
        let risk = classify_risk(1.0, 1);
        assert_eq!(risk, RiskLevel::High);
    }

    #[test]
    fn test_risk_level_high_concentration() {
        let risk = classify_risk(0.85, 3);
        assert_eq!(risk, RiskLevel::High);
    }

    #[test]
    fn test_risk_level_medium_concentration() {
        let risk = classify_risk(0.65, 3);
        assert_eq!(risk, RiskLevel::Medium);
    }

    #[test]
    fn test_risk_level_few_contributors() {
        let risk = classify_risk(0.5, 2);
        assert_eq!(risk, RiskLevel::Medium);
    }

    #[test]
    fn test_risk_level_low() {
        let risk = classify_risk(0.4, 5);
        assert_eq!(risk, RiskLevel::Low);
    }

    #[test]
    fn test_bus_factor_empty() {
        let contributors: HashMap<String, u32> = HashMap::new();
        assert_eq!(calculate_bus_factor(&contributors), 0);
    }

    #[test]
    fn test_bus_factor_single() {
        let mut contributors = HashMap::new();
        contributors.insert("Alice".to_string(), 100);
        assert_eq!(calculate_bus_factor(&contributors), 1);
    }

    #[test]
    fn test_bus_factor_even_split() {
        let mut contributors = HashMap::new();
        contributors.insert("Alice".to_string(), 50);
        contributors.insert("Bob".to_string(), 50);
        // 50% threshold requires one person
        assert_eq!(calculate_bus_factor(&contributors), 1);
    }

    #[test]
    fn test_bus_factor_three_way() {
        let mut contributors = HashMap::new();
        contributors.insert("Alice".to_string(), 40);
        contributors.insert("Bob".to_string(), 35);
        contributors.insert("Carol".to_string(), 25);
        // 50 lines needed, Alice (40) + Bob (35) covers it
        assert_eq!(calculate_bus_factor(&contributors), 2);
    }

    /// Two of five lines are less than the half of the lines.
    #[test]
    fn test_bus_factor_of_an_odd_number_of_lines_covers_the_half() {
        let contributors = HashMap::from([
            ("a".to_string(), 2),
            ("b".to_string(), 2),
            ("c".to_string(), 1),
        ]);
        assert_eq!(calculate_bus_factor(&contributors), 2);
        let large = HashMap::from([("a".to_string(), u32::MAX), ("b".to_string(), u32::MAX)]);
        assert_eq!(calculate_bus_factor(&large), 1);
    }

    #[test]
    fn test_bus_factor_dominant() {
        let mut contributors = HashMap::new();
        contributors.insert("Alice".to_string(), 90);
        contributors.insert("Bob".to_string(), 5);
        contributors.insert("Carol".to_string(), 5);
        // Alice alone covers 50%
        assert_eq!(calculate_bus_factor(&contributors), 1);
    }

    fn make_file(path: &str, owner: &str) -> FileOwnership {
        FileOwnership {
            file: path.to_string(),
            primary_owner: owner.to_string(),
            ownership_percent: 100.0,
            concentration: 1.0,
            total_lines: 100,
            unattributed_lines: 0,
            contributors: vec![Contributor {
                name: owner.to_string(),
                email: format!("{}@test.com", owner.to_lowercase()),
                lines_owned: 100,
                percentage: 100.0,
            }],
            is_silo: true,
            risk_level: RiskLevel::Low,
        }
    }

    #[test]
    fn test_get_top_contributors() {
        let files = vec![
            make_file("a.rs", "Alice"),
            make_file("b.rs", "Alice"),
            make_file("c.rs", "Alice"),
            make_file("d.rs", "Bob"),
            make_file("e.rs", "Bob"),
            make_file("f.rs", "Carol"),
            make_file("g.rs", "Dave"),
        ];

        let top = get_top_contributors(&files, 2);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].name, "Alice");
        assert_eq!(top[0].files_owned, 3);
        assert_eq!(top[1].name, "Bob");
        assert_eq!(top[1].files_owned, 2);
    }

    #[test]
    fn test_get_top_contributors_less_than_n() {
        let files = vec![make_file("a.rs", "Alice")];

        let top = get_top_contributors(&files, 5);
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].name, "Alice");
        assert_eq!(top[0].files_owned, 1);
    }

    #[test]
    fn test_summary_empty() {
        let summary = calculate_summary(&[], &HashMap::new());
        assert_eq!(summary.total_files, 0);
        assert_eq!(summary.bus_factor, 0);
        assert_eq!(summary.silo_count, 0);
    }

    #[test]
    fn test_summary_with_files() {
        let files = vec![
            FileOwnership {
                file: "a.rs".to_string(),
                primary_owner: "Alice".to_string(),
                ownership_percent: 80.0,
                concentration: 0.8,
                total_lines: 100,
                unattributed_lines: 0,
                contributors: vec![
                    Contributor {
                        name: "Alice".to_string(),
                        email: "".to_string(),
                        lines_owned: 80,
                        percentage: 80.0,
                    },
                    Contributor {
                        name: "Bob".to_string(),
                        email: "".to_string(),
                        lines_owned: 20,
                        percentage: 20.0,
                    },
                ],
                is_silo: false,
                risk_level: RiskLevel::High,
            },
            FileOwnership {
                file: "b.rs".to_string(),
                primary_owner: "Carol".to_string(),
                ownership_percent: 100.0,
                concentration: 1.0,
                total_lines: 50,
                unattributed_lines: 0,
                contributors: vec![Contributor {
                    name: "Carol".to_string(),
                    email: "".to_string(),
                    lines_owned: 50,
                    percentage: 100.0,
                }],
                is_silo: true,
                risk_level: RiskLevel::High,
            },
        ];

        let mut all_contributors = HashMap::new();
        all_contributors.insert("Alice".to_string(), 80);
        all_contributors.insert("Bob".to_string(), 20);
        all_contributors.insert("Carol".to_string(), 50);

        let summary = calculate_summary(&files, &all_contributors);
        assert_eq!(summary.total_files, 2);
        assert_eq!(summary.silo_count, 1);
        assert_eq!(summary.high_risk_count, 2);
        assert!((summary.avg_contributors - 1.5).abs() < 0.001);
        assert!((summary.max_concentration - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_risk_level_display() {
        assert_eq!(format!("{}", RiskLevel::High), "high");
        assert_eq!(format!("{}", RiskLevel::Medium), "medium");
        assert_eq!(format!("{}", RiskLevel::Low), "low");
    }

    #[test]
    fn test_file_ownership_serialization() {
        let ownership = FileOwnership {
            file: "test.rs".to_string(),
            primary_owner: "Alice".to_string(),
            ownership_percent: 75.0,
            concentration: 0.75,
            total_lines: 100,
            unattributed_lines: 0,
            contributors: vec![Contributor {
                name: "Alice".to_string(),
                email: "alice@example.com".to_string(),
                lines_owned: 75,
                percentage: 75.0,
            }],
            is_silo: false,
            risk_level: RiskLevel::Medium,
        };

        let json = serde_json::to_string(&ownership).unwrap();
        assert!(json.contains("\"file\":\"test.rs\""));
        assert!(json.contains("\"concentration\":0.75"));
        assert!(json.contains("\"risk_level\":\"Medium\""));
    }

    #[test]
    fn test_analyzer_trait_implementation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "ownership");
        assert!(analyzer.description().contains("knowledge"));
        assert!(analyzer.requires_git());
    }

    #[test]
    fn test_contributor_fields() {
        let contributor = Contributor {
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
            lines_owned: 150,
            percentage: 60.0,
        };
        assert_eq!(contributor.name, "Alice");
        assert_eq!(contributor.email, "alice@example.com");
        assert_eq!(contributor.lines_owned, 150);
        assert!((contributor.percentage - 60.0).abs() < 0.001);
    }
}
