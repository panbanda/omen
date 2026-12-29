//! JIT change risk analysis (Kamei et al. 2013).
//!
//! Predicts which commits are likely to introduce bugs using
//! Just-in-Time quality assurance features.
//!
//! # References
//!
//! - Kamei, Y., Shihab, E., et al. (2013) "A Large-Scale Empirical Study of
//!   Just-in-Time Quality Assurance", IEEE TSE 39(6)
//! - Zeng, Z., et al. (2021) "Deep Just-in-Time Defect Prediction" for modern
//!   weight calibration showing simple models match DL accuracy (~65%)
//! - Nagappan, N. & Ball, T. (2005) "Use of Relative Code Churn Measures to
//!   Predict System Defect Density", ICSE -- churn is a strong defect predictor
//! - Zimmermann, T. & Nagappan, N. (2008) "Predicting Defects using Network
//!   Analysis on Dependency Graphs", ICSE -- complexity is predictive but weaker
//!   than change metrics
//! - Bird, C., et al. (2011) "Don't Touch My Code! Examining the Effects of
//!   Ownership on Software Quality", FSE -- files with many minor contributors
//!   (diffuse ownership) have more defects than files with concentrated ownership
//!
//! # Weight rationale
//!
//! 75% change-scope factors, 25% file-level risk signals.
//!
//! Change-scope weights follow Kamei's logistic regression coefficients (median
//! across projects): la > entropy > fix > ld > nf > nuc > ndev > exp.
//!
//! File-level weights use churn > complexity > ownership_diffusion, reflecting
//! that churn is a stronger predictor than static complexity (Nagappan 2005),
//! and both are weaker than change-scope features.
//!
//! Ownership direction follows Bird et al.: diffuse ownership (low concentration)
//! increases risk. The `ownership_diffusion` signal is `1 - max_author_percentage`,
//! so files where no single author dominates score higher risk.
//!
//! # Implemented Features (8/14 from Kamei + 3 file-level signals)
//!
//! - LA: Lines added (strongest change-scope predictor)
//! - ENTROPY: Change distribution entropy
//! - FIX: Bug fix commit flag omen:ignore
//! - LD: Lines deleted
//! - NF: Number of files modified
//! - NUC: Unique commits to files
//! - NDEV: Number of developers
//! - EXP: Author experience (subsumes author familiarity)
//!
//! ## File-level risk signals
//!
//! - FILE_CHURN: Max historical churn of touched files (Nagappan 2005)
//! - FILE_COMPLEXITY: Max avg cyclomatic complexity (Zimmermann 2008)
//! - OWNERSHIP_DIFFUSION: 1 - max single-author ownership % (Bird 2011)
//!
//! # Not Implemented (documented limitation)
//!
//! - AGE: Average age of modified files
//! - REXP: Recent author experience
//! - SEXP: Subsystem experience
//! - LT: Lines in total (file size)
//! - NS: Number of subsystems
//! - ND: Number of directories

use std::collections::{HashMap, HashSet};
use std::path::Path;

use jiff::Timestamp;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::core::{percentile, AnalysisContext, Analyzer as AnalyzerTrait, Result, RowFilter};
use crate::git::{Blamer, FileChurnEntry, GitRepo};

/// Weights for change-level defect prediction features.
///
/// 75% change-scope factors (Kamei et al. 2013), 25% file-level signals.
///
/// Change-scope ordering follows Kamei's median logistic regression coefficients:
/// la > entropy > fix > ld > nf > nuc > ndev > exp.
///
/// File-level ordering: churn > complexity > ownership_diffusion, per Nagappan
/// (2005), Zimmermann (2008), and Bird (2011) respectively. These are weaker
/// predictors than change-scope features, hence the 75/25 split.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Weights {
    // -- Change-scope factors (75% total) --
    // Ordered by Kamei's median effect size across projects.
    /// Lines added -- strongest change-scope predictor (Kamei 2013)
    pub la: f64,
    /// Change entropy across files
    pub entropy: f64,
    /// Is bug fix commit? omen:ignore
    pub fix: f64,
    /// Lines deleted
    pub ld: f64,
    /// Number of files modified
    pub nf: f64,
    /// Number of unique prior commits
    pub nuc: f64,
    /// Number of developers
    pub ndev: f64,
    /// Author experience (inverted: less experience = more risk).
    /// Subsumes "author familiarity" -- Kamei's EXP already captures whether the
    /// author has worked on the affected files.
    pub exp: f64,

    // -- File-level risk signals (25% total) --
    /// Max historical churn of touched files (Nagappan & Ball 2005)
    pub file_churn: f64,
    /// Max avg cyclomatic complexity of touched files (Zimmermann 2008)
    pub file_complexity: f64,
    /// Ownership diffusion: 1 - max_author_percentage. Diffuse ownership (many
    /// minor contributors, no clear owner) correlates with more defects (Bird 2011).
    pub ownership_diffusion: f64,
}

impl Default for Weights {
    /// Default weights: 75% change-scope, 25% file-level.
    fn default() -> Self {
        Self {
            // Change-scope: 75% total, following Kamei's relative ordering
            la: 0.16,
            entropy: 0.14,
            fix: 0.12,
            ld: 0.08,
            nf: 0.08,
            nuc: 0.07,
            ndev: 0.05,
            exp: 0.05,
            // File-level: 25% total
            file_churn: 0.10,
            file_complexity: 0.08,
            ownership_diffusion: 0.07,
        }
    }
}

/// Percentile thresholds for risk level classification.
const HIGH_RISK_PERCENTILE: usize = 95;
const MEDIUM_RISK_PERCENTILE: usize = 80;

/// The smallest number of commits for which the 95th percentile is a
/// different commit from the maximum. With fewer commits, the percentile
/// thresholds are equal to the highest score, and the commit with that score
/// would be a high risk whatever its score is.
pub const MIN_COMMITS_FOR_PERCENTILE_LEVELS: usize = 20;

/// Thresholds for file-level risk recommendations.
const HIGH_COMPLEXITY_THRESHOLD: f64 = 10.0;
const HIGH_CHURN_THRESHOLD: f64 = 0.7;
const HIGH_DIFFUSION_THRESHOLD: f64 = 0.7;

/// Changes/JIT analyzer.
pub struct Analyzer {
    days: u32,
    weights: Weights,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        Self {
            days: 30,
            weights: Weights::default(),
        }
    }

    pub fn with_days(mut self, days: u32) -> Self {
        if days > 0 {
            self.days = days;
        }
        self
    }

    pub fn with_weights(mut self, weights: Weights) -> Self {
        self.weights = weights;
        self
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "changes"
    }

    fn description(&self) -> &'static str {
        "Predict which commits are likely to introduce bugs (JIT)"
    }

    /// A commit is a row when it changed a selected file. Its score is
    /// relative to all the commits of the window.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis.commits.retain(|commit| {
                commit
                    .files_modified
                    .iter()
                    .any(|file| selection.contains(file))
            });
            analysis.summary = summarize(&analysis.commits);
            analysis.churn_window = analysis.churn_window.take().map(|window| {
                window
                    .for_rows(analysis.commits.len())
                    .without_all_history()
            });
        })
    }

    fn requires_git(&self) -> bool {
        true
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        let git_repo = ctx
            .open_git()?
            .ok_or_else(|| crate::core::Error::git("Changes analyzer requires a git repository"))?;

        // Get commits from last N days
        let since = format!("{} days", self.days);
        let commits = ctx.git_log_with_stats(Some(&since), None)?;
        let raw_commits = commits_to_raw_commits(&commits)?;

        let churn_window = |rows: usize| {
            ctx.churn_window(self.days, commits.len())
                .map(|window| window.for_rows(rows).without_all_history())
        };
        if raw_commits.is_empty() {
            return Ok(Analysis {
                generated_at: Timestamp::now(),
                period_days: self.days,
                commits: Vec::new(),
                summary: Summary::default(),
                weights: self.weights.clone(),
                normalization: NormalizationStats::default(),
                risk_thresholds: RiskThresholds::default(),
                churn_window: churn_window(0),
            });
        }

        // Compute state-dependent features in chronological order (oldest first)
        let mut commits_chronological = raw_commits;
        commits_chronological.reverse();
        let (commits, file_churn_data) = compute_state_dependent_features(commits_chronological);

        // Collect all unique file paths across all commits
        let all_files: Vec<String> = {
            let mut seen = HashSet::new();
            commits
                .iter()
                .flat_map(|c| c.files_modified.iter().cloned())
                .filter(|f| seen.insert(f.clone()))
                .collect()
        };

        // Compute max churn for normalization
        let max_churn_count = file_churn_data
            .values()
            .map(|c| c.commit_count)
            .max()
            .unwrap_or(1);

        // Pre-compute file risk profiles once for all files
        let file_profiles = compute_file_risk_profiles(
            ctx.root,
            &git_repo.blamer()?,
            &all_files,
            &file_churn_data,
            max_churn_count,
        );

        // Build per-commit file risk signals
        let commit_file_risks: Vec<FileRiskSignals> = commits
            .iter()
            .map(|c| aggregate_file_risk(&file_profiles, &c.files_modified))
            .collect();

        // Calculate normalization stats (including file-level stats)
        let mut normalization = calculate_normalization_stats(&commits);
        // Update file complexity normalization from actual data
        let complexity_values: Vec<f64> = commit_file_risks
            .iter()
            .map(|fr| fr.max_complexity)
            .collect();
        if !complexity_values.is_empty() {
            let mut sorted = complexity_values.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            normalization.max_file_complexity = percentile(&sorted, 95.0).max(1.0);
        }

        // First pass: compute all risk scores
        let scores: Vec<f64> = commits
            .iter()
            .zip(commit_file_risks.iter())
            .map(|(c, fr)| calculate_risk(c, &self.weights, &normalization, fr))
            .collect();

        // An automated commit has a fixed score. It is not a rank among the
        // commits of people, thus it is not a part of the thresholds.
        let mut ranked_scores: Vec<f64> = commits
            .iter()
            .zip(&scores)
            .filter(|(features, _)| !features.is_automated)
            .map(|(_, score)| *score)
            .collect();
        ranked_scores.sort_by(f64::total_cmp);
        let risk_thresholds = risk_thresholds_of(&ranked_scores);

        // Second pass: build commit risks with risk levels
        let mut commit_risks: Vec<CommitRisk> = commits
            .iter()
            .zip(scores.iter())
            .zip(commit_file_risks)
            .map(|((features, &score), file_risk)| {
                let risk_level = commit_risk_level(features, score, &risk_thresholds);
                build_commit_risk(
                    features,
                    score,
                    &self.weights,
                    &normalization,
                    risk_level,
                    file_risk,
                )
            })
            .collect();

        // The highest risk score is first. Of two commits with the same
        // score, the newer one is first, and a commit without a date is last.
        // The hash breaks a tie.
        commit_risks.sort_by(|a, b| {
            b.risk_score
                .total_cmp(&a.risk_score)
                .then_with(|| b.timestamp.cmp(&a.timestamp))
                .then_with(|| a.commit_hash.cmp(&b.commit_hash))
        });

        let churn_window = churn_window(commit_risks.len());
        Ok(Analysis {
            generated_at: Timestamp::now(),
            period_days: self.days,
            summary: summarize(&commit_risks),
            commits: commit_risks,
            weights: self.weights.clone(),
            normalization,
            risk_thresholds,
            churn_window,
        })
    }
}

/// The numbers of the rows.
fn summarize(commits: &[CommitRisk]) -> Summary {
    if commits.is_empty() {
        return Summary::default();
    }
    let count = |level: RiskLevel| {
        commits
            .iter()
            .filter(|commit| commit.risk_level == level)
            .count()
    };
    let mut scores: Vec<f64> = commits.iter().map(|commit| commit.risk_score).collect();
    scores.sort_by(f64::total_cmp);
    // The sum of sorted values does not depend on the order of the rows.
    let avg_risk_score = scores.iter().sum::<f64>() / scores.len() as f64;
    Summary {
        total_commits: commits.len(),
        high_risk_count: count(RiskLevel::High),
        medium_risk_count: count(RiskLevel::Medium),
        low_risk_count: count(RiskLevel::Low),
        bug_fix_count: commits.iter().filter(|commit| commit.is_fix).count(),
        avg_risk_score,
        p50_risk_score: percentile(&scores, 50.0),
        p95_risk_score: percentile(&scores, 95.0),
    }
}

/// The thresholds of the risk levels for the scores of one window, in
/// ascending order.
///
/// A window with enough commits has percentile thresholds: the level tells
/// how a commit compares with the other commits of the window. A window with
/// fewer commits has the fixed thresholds, because a percentile of a few
/// scores is one of those scores. A window in which a percentile is the
/// lowest score also has the fixed thresholds, because each commit would then
/// be at the threshold or above it.
fn risk_thresholds_of(sorted_scores: &[f64]) -> RiskThresholds {
    if sorted_scores.len() < MIN_COMMITS_FOR_PERCENTILE_LEVELS {
        return RiskThresholds::default();
    }
    let medium_threshold = percentile(sorted_scores, MEDIUM_RISK_PERCENTILE as f64);
    if medium_threshold <= sorted_scores[0] {
        return RiskThresholds::default();
    }
    RiskThresholds {
        high_threshold: percentile(sorted_scores, HIGH_RISK_PERCENTILE as f64),
        medium_threshold,
        basis: ThresholdBasis::Percentile,
    }
}

/// The risk level of a commit. An automated commit always has a low risk.
fn commit_risk_level(
    features: &CommitFeatures,
    score: f64,
    thresholds: &RiskThresholds,
) -> RiskLevel {
    if features.is_automated {
        return RiskLevel::Low;
    }
    get_risk_level(score, thresholds)
}

/// Raw commit data from git log.
#[derive(Debug, Clone)]
struct RawCommit {
    features: CommitFeatures,
}

/// Commit features for change risk analysis.
#[derive(Debug, Clone, Default)]
struct CommitFeatures {
    commit_hash: String,
    author: String,
    message: String,
    timestamp: Option<Timestamp>,
    is_fix: bool,
    is_automated: bool,
    entropy: f64,
    lines_added: i32,
    lines_deleted: i32,
    num_files: i32,
    unique_changes: i32,
    num_developers: i32,
    author_experience: i32,
    files_modified: Vec<String>,
}

/// Per-file risk profile computed from complexity, churn, and blame.
#[derive(Debug, Clone, Default)]
struct FileRiskProfile {
    avg_cyclomatic: f64,
    churn_score: f64,
    /// The share of the author with the most lines. It is absent when git
    /// has no blame for the file, or when no author is known.
    ownership_concentration: Option<f64>,
}

/// Accumulated churn data per file from git history.
#[derive(Debug, Clone, Default)]
struct FileChurnData {
    commit_count: i32,
}

/// Aggregated file-level risk signals across all files in a commit or PR.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileRiskSignals {
    pub max_complexity: f64,
    pub max_churn: f64,
    /// 1 - max_author_percentage. Higher = more diffuse ownership = more risk.
    /// Per Bird et al. (2011), files with many minor contributors have more defects.
    pub ownership_diffusion: f64,
}

// Output types

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub generated_at: Timestamp,
    pub period_days: u32,
    pub commits: Vec<CommitRisk>,
    pub summary: Summary,
    pub weights: Weights,
    pub normalization: NormalizationStats,
    pub risk_thresholds: RiskThresholds,
    /// The window that gave these numbers. See `crate::git::ChurnWindow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub churn_window: Option<crate::git::ChurnWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitRisk {
    pub commit_hash: String,
    pub author: String,
    pub message: String,
    /// The date of the author. It is absent for a commit without a date. See
    /// `crate::git::commit_date`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<Timestamp>,
    pub risk_score: f64,
    pub risk_level: RiskLevel,
    pub contributing_factors: HashMap<String, f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
    pub files_modified: Vec<String>,
    pub file_risk: FileRiskSignals,
    /// The commit is a bug fix. `message` can be too short to tell it.
    #[serde(skip)]
    pub is_fix: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub total_commits: usize,
    pub high_risk_count: usize,
    pub medium_risk_count: usize,
    pub low_risk_count: usize,
    pub bug_fix_count: usize,
    pub avg_risk_score: f64,
    pub p50_risk_score: f64,
    pub p95_risk_score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizationStats {
    pub max_lines_added: i32,
    pub max_lines_deleted: i32,
    pub max_num_files: i32,
    pub max_unique_changes: i32,
    pub max_num_developers: i32,
    pub max_author_experience: i32,
    pub max_entropy: f64,
    pub max_file_complexity: f64,
    pub max_file_churn: f64,
}

impl Default for NormalizationStats {
    fn default() -> Self {
        Self {
            max_lines_added: 1,
            max_lines_deleted: 1,
            max_num_files: 1,
            max_unique_changes: 1,
            max_num_developers: 1,
            max_author_experience: 1,
            max_entropy: 1.0,
            max_file_complexity: 15.0,
            max_file_churn: 1.0,
        }
    }
}

/// How the thresholds of the risk levels got their values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdBasis {
    /// The fixed thresholds. The window has too few commits for a percentile.
    #[default]
    Absolute,
    /// The 95th and the 80th percentile of the scores of the window.
    Percentile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskThresholds {
    pub high_threshold: f64,
    pub medium_threshold: f64,
    #[serde(default)]
    pub basis: ThresholdBasis,
}

impl Default for RiskThresholds {
    fn default() -> Self {
        Self {
            high_threshold: 0.6,
            medium_threshold: 0.3,
            basis: ThresholdBasis::Absolute,
        }
    }
}

/// The Conventional Commit types that are not a fix.
const NOT_FIX_TYPES: &[&str] = &[
    "feat", "refactor", "perf", "docs", "chore", "test", "ci", "build", "style",
];

/// The Conventional Commit type of the subject, as in `type(scope)!: text`.
fn conventional_commit_type(message: &str) -> Option<String> {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN
        .get_or_init(|| Regex::new(r"^\s*([A-Za-z]+)(\([^)]*\))?!?:\s").expect("valid regex"));
    let subject = message.lines().next().unwrap_or("");
    pattern
        .captures(subject)
        .map(|captures| captures[1].to_ascii_lowercase())
}

/// A known Conventional Commit type in the subject decides. Other messages
/// use the bug fix patterns of Mockus and Votta (2000) on the subject cut to
/// 80 characters. `message` is the whole message, because the cut can remove
/// the `): ` of a long scope. omen:ignore
fn is_bug_fix_commit(message: &str) -> bool {
    match conventional_commit_type(message).as_deref() {
        Some("fix") => return true,
        Some(kind) if NOT_FIX_TYPES.contains(&kind) => return false,
        _ => {}
    }
    static PATTERNS: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)\bfix(es|ed|ing)?\b").expect("valid regex"),
            Regex::new(r"(?i)\bbug\b").expect("valid regex"),
            Regex::new(r"(?i)\bbugfix\b").expect("valid regex"),
            Regex::new(r"(?i)\bpatch(es|ed|ing)?\b").expect("valid regex"),
            Regex::new(r"(?i)\bresolve[sd]?\b").expect("valid regex"),
            Regex::new(r"(?i)\bclose[sd]?\s+#\d+").expect("valid regex"),
            Regex::new(r"(?i)\bfixes?\s+#\d+").expect("valid regex"),
            Regex::new(r"(?i)\bdefect\b").expect("valid regex"),
            Regex::new(r"(?i)\bissue\b").expect("valid regex"),
            Regex::new(r"(?i)\berror\b").expect("valid regex"),
            Regex::new(r"(?i)\bcrash(es|ed|ing)?\b").expect("valid regex"),
        ]
    });

    let subject = truncate_message(message);
    patterns.iter().any(|p| p.is_match(&subject))
}

// Automated/trivial commit patterns
fn is_automated_commit(message: &str) -> bool {
    static PATTERNS: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"(?i)^\s*chore:\s*updated?\s+(image\s+)?tag").expect("valid regex"),
            Regex::new(r"(?i)\[skip ci\]").expect("valid regex"),
            Regex::new(r"(?i)^\s*Merge\s+(pull\s+request|branch)").expect("valid regex"),
            Regex::new(r"(?i)^\s*chore\(deps\):").expect("valid regex"),
            Regex::new(r"(?i)^\s*chore:\s*bump\s+version").expect("valid regex"),
            Regex::new(r"(?i)^\s*ci:").expect("valid regex"),
            Regex::new(r"(?i)^\s*docs?:").expect("valid regex"),
            Regex::new(r"(?i)^\s*style:").expect("valid regex"),
        ]
    });

    patterns.iter().any(|p| p.is_match(message))
}

/// Convert gix Commits to RawCommits for risk analysis.
fn commits_to_raw_commits(commits: &[crate::git::Commit]) -> Result<Vec<RawCommit>> {
    let mut raw_commits = Vec::new();

    for commit in commits {
        let message = truncate_message(&commit.message);

        let mut lines_per_file: HashMap<String, i32> = HashMap::new();
        let mut lines_added = 0i32;
        let mut lines_deleted = 0i32;
        let mut files_modified = Vec::new();

        for file_change in &commit.files {
            let path_str = file_change.path.to_string_lossy().to_string();
            let added = file_change.additions as i32;
            let deleted = file_change.deletions as i32;

            lines_added += added;
            lines_deleted += deleted;
            files_modified.push(path_str.clone());
            *lines_per_file.entry(path_str).or_insert(0) += added + deleted;
        }

        let entropy = calculate_entropy(&lines_per_file);

        raw_commits.push(RawCommit {
            features: CommitFeatures {
                commit_hash: commit.sha.clone(),
                author: commit.author.clone(),
                message: message.clone(),
                timestamp: crate::git::commit_date(commit.timestamp),
                is_fix: is_bug_fix_commit(&commit.message),
                is_automated: is_automated_commit(&message),
                entropy,
                lines_added,
                lines_deleted,
                num_files: files_modified.len() as i32,
                files_modified,
                ..Default::default()
            },
        });
    }

    Ok(raw_commits)
}

/// Parse git log output into raw commits.
#[cfg(test)]
fn parse_git_log(output: &str) -> Result<Vec<RawCommit>> {
    let mut commits = Vec::new();
    let mut current: Option<RawCommit> = None;
    let mut current_lines_per_file: HashMap<String, i32> = HashMap::new();

    for line in output.lines() {
        if line.is_empty() {
            continue;
        }

        // Check if this is a commit header line
        if line.contains('|') && !line.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            // Save previous commit
            if let Some(mut commit) = current.take() {
                commit.features.num_files = commit.features.files_modified.len() as i32;
                commit.features.entropy = calculate_entropy(&current_lines_per_file);
                commits.push(commit);
                current_lines_per_file.clear();
            }

            // Parse new commit header
            let parts: Vec<&str> = line.splitn(4, '|').collect();
            if parts.len() >= 4 {
                let hash = parts[0].to_string();
                let author = parts[1].to_string();
                let timestamp = parts[2].parse().ok();
                let message = truncate_message(parts[3]);

                current = Some(RawCommit {
                    features: CommitFeatures {
                        commit_hash: hash,
                        author,
                        message: message.clone(),
                        timestamp,
                        is_fix: is_bug_fix_commit(parts[3]),
                        is_automated: is_automated_commit(&message),
                        ..Default::default()
                    },
                });
            }
        } else if let Some(ref mut commit) = current {
            // Parse numstat line: added\tdeleted\tfilename
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                let added: i32 = parts[0].parse().unwrap_or(0);
                let deleted: i32 = parts[1].parse().unwrap_or(0);
                let file = parts[2].to_string();

                commit.features.lines_added += added;
                commit.features.lines_deleted += deleted;
                commit.features.files_modified.push(file.clone());
                *current_lines_per_file.entry(file).or_insert(0) += added + deleted;
            }
        }
    }

    // Don't forget the last commit
    if let Some(mut commit) = current.take() {
        commit.features.num_files = commit.features.files_modified.len() as i32;
        commit.features.entropy = calculate_entropy(&current_lines_per_file);
        commits.push(commit);
    }

    Ok(commits)
}

/// Truncate commit message to first line or 80 chars.
fn truncate_message(message: &str) -> String {
    let first_line = message.lines().next().unwrap_or(message);
    if first_line.len() > 80 {
        let end = first_line.floor_char_boundary(77);
        format!("{}...", &first_line[..end])
    } else {
        first_line.trim().to_string()
    }
}

/// Calculate Shannon entropy of changes across files.
fn calculate_entropy(lines_per_file: &HashMap<String, i32>) -> f64 {
    if lines_per_file.is_empty() {
        return 0.0;
    }

    let total: i32 = lines_per_file.values().sum();
    if total == 0 {
        return 0.0;
    }

    // A sum of floating-point numbers depends on the sequence of its terms,
    // and the sequence of the map is different in each run.
    let mut line_counts: Vec<i32> = lines_per_file.values().copied().collect();
    line_counts.sort_unstable();

    let mut entropy = 0.0;
    for lines in line_counts {
        if lines > 0 {
            let p = lines as f64 / total as f64;
            entropy -= p * p.log2();
        }
    }

    entropy
}

/// Compute state-dependent features in chronological order.
/// Returns (commit features, file churn data accumulated across all commits).
fn compute_state_dependent_features(
    raw_commits: Vec<RawCommit>,
) -> (Vec<CommitFeatures>, HashMap<String, FileChurnData>) {
    let mut author_commits: HashMap<String, i32> = HashMap::new();
    // The positions of the commits that changed each file.
    let mut file_commits: HashMap<String, Vec<usize>> = HashMap::new();
    let mut file_authors: HashMap<String, HashSet<String>> = HashMap::new();

    let mut commits = Vec::new();
    // The last commit that counted each earlier commit. A commit that changed
    // more than one of the touched files thus counts one time.
    let mut counted_by: Vec<usize> = Vec::new();

    for (position, raw) in raw_commits.into_iter().enumerate() {
        let mut features = raw.features;
        let author = features.author.clone();

        // Look up state BEFORE this commit
        features.author_experience = *author_commits.get(&author).unwrap_or(&0);

        // Calculate NumDevelopers and UniqueChanges from state BEFORE this commit
        let mut unique_devs: HashSet<&str> = HashSet::new();
        let mut prior_commits = 0;

        for file_path in &features.files_modified {
            for &prior in file_commits.get(file_path).into_iter().flatten() {
                if std::mem::replace(&mut counted_by[prior], position) != position {
                    prior_commits += 1;
                }
            }
            if let Some(authors) = file_authors.get(file_path) {
                for auth in authors {
                    unique_devs.insert(auth);
                }
            }
        }

        features.num_developers = unique_devs.len() as i32;
        features.unique_changes = prior_commits;

        commits.push(features.clone());

        // Update state AFTER processing (for future commits)
        counted_by.push(position);
        *author_commits.entry(author.clone()).or_insert(0) += 1;
        for file in &features.files_modified {
            file_commits.entry(file.clone()).or_default().push(position);
            file_authors
                .entry(file.clone())
                .or_default()
                .insert(author.clone());
        }
    }

    // Build file churn data from accumulated state
    let churn_data: HashMap<String, FileChurnData> = file_commits
        .into_iter()
        .map(|(path, commits)| {
            (
                path,
                FileChurnData {
                    commit_count: commits.len() as i32,
                },
            )
        })
        .collect();

    (commits, churn_data)
}

/// Compute file risk profiles for all unique files, whose paths are relative
/// to `root`.
///
/// Uses complexity analysis and git blame in parallel via rayon. A file that
/// has no complexity or no blame has no such signal.
fn compute_file_risk_profiles(
    root: &Path,
    blamer: &Blamer,
    files: &[String],
    file_churn: &HashMap<String, FileChurnData>,
    max_churn: i32,
) -> HashMap<String, FileRiskProfile> {
    use rayon::prelude::*;

    let complexity_analyzer = crate::analyzers::complexity::Analyzer::default();
    crate::analyzers::complexity::warn_over_size_limit(root, files.iter().map(Path::new));

    files
        .par_iter()
        .map(|file| {
            let mut profile = FileRiskProfile::default();

            // Complexity
            if let Ok(result) = complexity_analyzer.analyze_file(&root.join(file)) {
                profile.avg_cyclomatic = result.avg_cyclomatic;
            }

            // Churn
            if let Some(churn) = file_churn.get(file.as_str()) {
                profile.churn_score = if max_churn > 0 {
                    safe_normalize_int(churn.commit_count, max_churn)
                } else {
                    0.0
                };
            }

            // Ownership concentration via blame
            match blamer.blame(Path::new(file)) {
                Ok(blame) => {
                    profile.ownership_concentration = blame.and_then(|blame| {
                        blame
                            .authors
                            .values()
                            .map(|author| author.percentage / 100.0)
                            .max_by(f64::total_cmp)
                    });
                }
                Err(error) => {
                    tracing::warn!(%file, %error, "Git gave no blame for the file");
                }
            }

            (file.clone(), profile)
        })
        .collect()
}

/// Aggregate per-file profiles into a single `FileRiskSignals` for the given files.
fn aggregate_file_risk(
    profiles: &HashMap<String, FileRiskProfile>,
    touched_files: &[String],
) -> FileRiskSignals {
    if touched_files.is_empty() {
        return FileRiskSignals::default();
    }

    let mut max_complexity = 0.0f64;
    let mut max_churn = 0.0f64;
    let mut max_diffusion = 0.0f64;

    for file in touched_files {
        if let Some(profile) = profiles.get(file) {
            max_complexity = max_complexity.max(profile.avg_cyclomatic);
            max_churn = max_churn.max(profile.churn_score);
            // ownership_concentration is max author %. Diffusion = 1 - concentration.
            // Higher diffusion = more minor contributors = more defect-prone (Bird 2011).
            // A file without a known author says nothing about its ownership.
            if let Some(concentration) = profile.ownership_concentration {
                max_diffusion = max_diffusion.max(1.0 - concentration);
            }
        }
    }

    FileRiskSignals {
        max_complexity,
        max_churn,
        ownership_diffusion: max_diffusion,
    }
}

/// Calculate 95th percentile normalization stats.
fn calculate_normalization_stats(commits: &[CommitFeatures]) -> NormalizationStats {
    if commits.is_empty() {
        return NormalizationStats::default();
    }

    let mut lines_added: Vec<f64> = commits.iter().map(|c| c.lines_added as f64).collect();
    let mut lines_deleted: Vec<f64> = commits.iter().map(|c| c.lines_deleted as f64).collect();
    let mut num_files: Vec<f64> = commits.iter().map(|c| c.num_files as f64).collect();
    let mut unique_changes: Vec<f64> = commits.iter().map(|c| c.unique_changes as f64).collect();
    let mut num_developers: Vec<f64> = commits.iter().map(|c| c.num_developers as f64).collect();
    let mut author_experience: Vec<f64> =
        commits.iter().map(|c| c.author_experience as f64).collect();
    let mut entropy: Vec<f64> = commits.iter().map(|c| c.entropy).collect();

    lines_added.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    lines_deleted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    num_files.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    unique_changes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    num_developers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    author_experience.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    entropy.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    NormalizationStats {
        max_lines_added: percentile(&lines_added, 95.0).max(1.0) as i32,
        max_lines_deleted: percentile(&lines_deleted, 95.0).max(1.0) as i32,
        max_num_files: percentile(&num_files, 95.0).max(1.0) as i32,
        max_unique_changes: percentile(&unique_changes, 95.0).max(1.0) as i32,
        max_num_developers: percentile(&num_developers, 95.0).max(1.0) as i32,
        max_author_experience: percentile(&author_experience, 95.0).max(1.0) as i32,
        max_entropy: percentile(&entropy, 95.0).max(1.0),
        // File-level stats are set to defaults here; caller updates from actual data.
        max_file_complexity: 15.0,
        max_file_churn: 1.0,
    }
}

/// Calculate risk score for a commit.
fn calculate_risk(
    features: &CommitFeatures,
    weights: &Weights,
    norm: &NormalizationStats,
    file_risk: &FileRiskSignals,
) -> f64 {
    // Automated commits are inherently low risk
    if features.is_automated {
        return 0.05;
    }

    let factors = risk_factors(features, weights, norm, file_risk);
    // The sum of floating-point numbers depends on the sequence of its terms.
    let score: f64 = factors.iter().map(|(_, value)| value).sum();
    score.clamp(0.0, 1.0)
}

/// The part of each feature in the risk score. The score is their sum.
fn risk_factors(
    features: &CommitFeatures,
    weights: &Weights,
    norm: &NormalizationStats,
    file_risk: &FileRiskSignals,
) -> [(&'static str, f64); 11] {
    let fix = if features.is_fix { 1.0 } else { 0.0 };
    // Experience is inverted: less experience = more risk
    let inexperience =
        1.0 - safe_normalize_int(features.author_experience, norm.max_author_experience);
    [
        (
            "lines_added",
            weights.la * safe_normalize_int(features.lines_added, norm.max_lines_added),
        ),
        (
            "entropy",
            weights.entropy * safe_normalize(features.entropy, norm.max_entropy),
        ),
        ("fix", weights.fix * fix),
        (
            "lines_deleted",
            weights.ld * safe_normalize_int(features.lines_deleted, norm.max_lines_deleted),
        ),
        (
            "num_files",
            weights.nf * safe_normalize_int(features.num_files, norm.max_num_files),
        ),
        (
            "unique_changes",
            weights.nuc * safe_normalize_int(features.unique_changes, norm.max_unique_changes),
        ),
        (
            "num_developers",
            weights.ndev * safe_normalize_int(features.num_developers, norm.max_num_developers),
        ),
        ("experience", weights.exp * inexperience),
        (
            "file_churn",
            weights.file_churn * safe_normalize(file_risk.max_churn, norm.max_file_churn),
        ),
        (
            "file_complexity",
            weights.file_complexity
                * safe_normalize(file_risk.max_complexity, norm.max_file_complexity),
        ),
        // ownership_diffusion is already 0-1 (1 - max_author_percentage)
        (
            "ownership_diffusion",
            weights.ownership_diffusion * file_risk.ownership_diffusion,
        ),
    ]
}

fn safe_normalize(value: f64, max: f64) -> f64 {
    if max <= 0.0 {
        return 0.0;
    }
    if value >= max {
        return 1.0;
    }
    value / max
}

fn safe_normalize_int(value: i32, max: i32) -> f64 {
    if max <= 0 {
        return 0.0;
    }
    if value >= max {
        return 1.0;
    }
    value as f64 / max as f64
}

fn get_risk_level(score: f64, thresholds: &RiskThresholds) -> RiskLevel {
    if score >= thresholds.high_threshold {
        RiskLevel::High
    } else if score >= thresholds.medium_threshold {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    }
}

fn build_commit_risk(
    features: &CommitFeatures,
    score: f64,
    weights: &Weights,
    norm: &NormalizationStats,
    risk_level: RiskLevel,
    file_risk: FileRiskSignals,
) -> CommitRisk {
    let factors: HashMap<String, f64> = risk_factors(features, weights, norm, &file_risk)
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect();

    let recommendations = generate_recommendations(features, score, &factors, &file_risk);

    CommitRisk {
        commit_hash: features.commit_hash.clone(),
        author: features.author.clone(),
        message: features.message.clone(),
        timestamp: features.timestamp,
        risk_score: score,
        risk_level,
        contributing_factors: factors,
        recommendations,
        files_modified: features.files_modified.clone(),
        file_risk,
        is_fix: features.is_fix,
    }
}

fn generate_recommendations(
    features: &CommitFeatures,
    score: f64,
    factors: &HashMap<String, f64>,
    file_risk: &FileRiskSignals,
) -> Vec<String> {
    let mut recs = Vec::new();

    if features.is_fix {
        recs.push("Bug fix commit - ensure comprehensive testing of the fix".to_string());
    }

    if factors.get("entropy").copied().unwrap_or(0.0) > 0.15 {
        recs.push("High change entropy - review each modified file carefully".to_string());
    }

    if factors.get("lines_added").copied().unwrap_or(0.0) > 0.15 {
        recs.push("Large addition - consider splitting into smaller commits".to_string());
    }

    if factors.get("num_files").copied().unwrap_or(0.0) > 0.08 {
        recs.push("Many files modified - ensure changes are logically related".to_string());
    }

    if factors.get("experience").copied().unwrap_or(0.0) > 0.04 {
        recs.push(
            "Author has limited experience with these files - request senior review".to_string(),
        );
    }

    if file_risk.max_complexity > HIGH_COMPLEXITY_THRESHOLD {
        recs.push("Touches high-complexity files - ensure thorough test coverage".to_string());
    }

    if file_risk.max_churn > HIGH_CHURN_THRESHOLD {
        recs.push(
            "Touches historically volatile files - changes here often introduce bugs".to_string(),
        );
    }

    if file_risk.ownership_diffusion > HIGH_DIFFUSION_THRESHOLD {
        recs.push(
            "Touches files with diffuse ownership (no clear owner) - ensure someone takes responsibility for review".to_string(),
        );
    }

    if score >= 0.7 {
        recs.push("HIGH RISK: Prioritize code review and add comprehensive tests".to_string());
    } else if score >= 0.5 {
        recs.push("Elevated risk: Consider additional testing before merge".to_string());
    }

    if recs.is_empty() {
        recs.push("Low risk commit - standard review process recommended".to_string());
    }

    recs
}

/// Calculate percentile from sorted slice.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_one_commit_with_a_low_score_is_not_a_high_risk() {
        let thresholds = risk_thresholds_of(&[0.05]);
        assert_eq!(thresholds.basis, ThresholdBasis::Absolute);
        assert_eq!(get_risk_level(0.05, &thresholds), RiskLevel::Low);
        assert_eq!(get_risk_level(0.45, &thresholds), RiskLevel::Medium);
        assert_eq!(get_risk_level(0.75, &thresholds), RiskLevel::High);
    }

    #[test]
    fn test_window_with_enough_commits_has_percentile_thresholds() {
        let few: Vec<f64> = (0..MIN_COMMITS_FOR_PERCENTILE_LEVELS - 1)
            .map(|position| position as f64 / 100.0)
            .collect();
        assert_eq!(risk_thresholds_of(&few).basis, ThresholdBasis::Absolute);

        let enough: Vec<f64> = (0..MIN_COMMITS_FOR_PERCENTILE_LEVELS)
            .map(|position| position as f64 / 100.0)
            .collect();
        let thresholds = risk_thresholds_of(&enough);
        assert_eq!(thresholds.basis, ThresholdBasis::Percentile);
        assert!(thresholds.high_threshold > thresholds.medium_threshold);
        // The 95th percentile of 20 scores is the score before the highest one.
        let high: Vec<&f64> = enough
            .iter()
            .filter(|score| get_risk_level(**score, &thresholds) == RiskLevel::High)
            .collect();
        assert_eq!(high.len(), 2);
    }

    /// A percentile of equal scores is the score itself, and each commit
    /// would then be a high risk.
    #[test]
    fn test_equal_scores_have_the_fixed_thresholds() {
        let equal = vec![0.2; 24];
        let thresholds = risk_thresholds_of(&equal);
        assert_eq!(thresholds.basis, ThresholdBasis::Absolute);
        assert_eq!(get_risk_level(0.2, &thresholds), RiskLevel::Low);

        let mut mostly_equal = vec![0.2; 28];
        mostly_equal.extend([0.4, 0.5]);
        let thresholds = risk_thresholds_of(&mostly_equal);
        assert_eq!(get_risk_level(0.2, &thresholds), RiskLevel::Low);
    }

    /// A commit that touched two files is one prior commit of a change of
    /// the same two files.
    #[test]
    fn test_unique_changes_counts_each_prior_commit_one_time() {
        let commit = |files: &[&str]| RawCommit {
            features: CommitFeatures {
                author: "A".to_string(),
                files_modified: files.iter().map(|file| file.to_string()).collect(),
                ..Default::default()
            },
        };
        let (commits, churn) = compute_state_dependent_features(vec![
            commit(&["a.rs", "b.rs"]),
            commit(&["a.rs", "b.rs"]),
            commit(&["b.rs"]),
            commit(&["a.rs", "b.rs"]),
        ]);
        let prior: Vec<i32> = commits.iter().map(|commit| commit.unique_changes).collect();
        assert_eq!(prior, [0, 1, 2, 3]);
        assert_eq!(churn["a.rs"].commit_count, 3);
        assert_eq!(churn["b.rs"].commit_count, 4);
    }

    #[test]
    fn test_default_weights() {
        let weights = Weights::default();
        let total = weights.la
            + weights.entropy
            + weights.fix
            + weights.ld
            + weights.nf
            + weights.nuc
            + weights.ndev
            + weights.exp
            + weights.file_churn
            + weights.file_complexity
            + weights.ownership_diffusion;
        assert!((total - 1.0).abs() < 0.001, "Weights should sum to 1.0");
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new().with_days(60);
        assert_eq!(analyzer.days, 60);
    }

    #[test]
    fn test_bug_fix_detection() {
        assert!(is_bug_fix_commit("Fix crash on startup"));
        assert!(is_bug_fix_commit("Fixes #123"));
        assert!(is_bug_fix_commit("bugfix: memory leak"));
        assert!(is_bug_fix_commit("Resolve issue with login"));
        assert!(is_bug_fix_commit("Patch security vulnerability"));
        assert!(!is_bug_fix_commit("Add new feature"));
        assert!(!is_bug_fix_commit("Update dependencies"));
    }

    /// A Conventional Commit type decides. The keyword rule applies only to a
    /// subject without a known type.
    #[test]
    fn test_bug_fix_detection_with_conventional_commit_type() {
        for message in [
            "fix: handle the empty list",
            "fix(api): restore the old field",
            "fix!: drop the broken option",
            "Fix: crash on startup",
        ] {
            assert!(is_bug_fix_commit(message), "{message}");
        }
        for message in [
            "refactor: clean up error system",
            "feat: restrict the issue list to members",
            "perf: speed up the fix of the index",
            "docs: explain the bug report form",
            "chore(deps): patch lodash",
            "test: cover the crash on startup",
            "ci: resolve the cache key",
            "build: fix the release script",
            "style: fix the indentation",
        ] {
            assert!(!is_bug_fix_commit(message), "{message}");
        }
        assert!(is_bug_fix_commit("hotfix: resolve the login error"));
        assert!(is_bug_fix_commit(
            "Fix crash on startup\n\nfeat: is in the body"
        ));
    }

    #[test]
    fn test_automated_commit_detection() {
        assert!(is_automated_commit("Merge pull request #123"));
        assert!(is_automated_commit("chore(deps): bump lodash"));
        assert!(is_automated_commit("ci: update workflow"));
        assert!(is_automated_commit("docs: update README"));
        assert!(is_automated_commit("[skip ci] minor change"));
        assert!(!is_automated_commit("Add authentication feature"));
        assert!(!is_automated_commit("Fix bug in parser"));
    }

    #[test]
    fn test_entropy_calculation() {
        // Single file: entropy = 0
        let mut single = HashMap::new();
        single.insert("file.rs".to_string(), 100);
        assert_eq!(calculate_entropy(&single), 0.0);

        // Two equal files: entropy = 1.0
        let mut two_equal = HashMap::new();
        two_equal.insert("a.rs".to_string(), 50);
        two_equal.insert("b.rs".to_string(), 50);
        assert!((calculate_entropy(&two_equal) - 1.0).abs() < 0.001);

        // Empty: entropy = 0
        let empty: HashMap<String, i32> = HashMap::new();
        assert_eq!(calculate_entropy(&empty), 0.0);
    }

    #[test]
    fn test_percentile_calculation() {
        let values: Vec<f64> = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        // P50 with 10 items: idx = round(0.5 * 9) = 5, value = 6.0
        assert!((percentile(&values, 50.0) - 6.0).abs() < 0.001);
        // P95 with 10 items: idx = round(0.95 * 9) = 9, value = 10.0
        assert!((percentile(&values, 95.0) - 10.0).abs() < 0.001);
        assert_eq!(percentile::<f64>(&[], 50.0), 0.0);
    }

    #[test]
    fn test_safe_normalize() {
        assert_eq!(safe_normalize(50.0, 100.0), 0.5);
        assert_eq!(safe_normalize(100.0, 100.0), 1.0);
        assert_eq!(safe_normalize(150.0, 100.0), 1.0);
        assert_eq!(safe_normalize(50.0, 0.0), 0.0);
    }

    #[test]
    fn test_safe_normalize_int() {
        assert_eq!(safe_normalize_int(50, 100), 0.5);
        assert_eq!(safe_normalize_int(100, 100), 1.0);
        assert_eq!(safe_normalize_int(150, 100), 1.0);
        assert_eq!(safe_normalize_int(50, 0), 0.0);
    }

    #[test]
    fn test_risk_level() {
        let thresholds = RiskThresholds {
            high_threshold: 0.8,
            medium_threshold: 0.5,
            basis: ThresholdBasis::Percentile,
        };
        assert_eq!(get_risk_level(0.9, &thresholds), RiskLevel::High);
        assert_eq!(get_risk_level(0.6, &thresholds), RiskLevel::Medium);
        assert_eq!(get_risk_level(0.3, &thresholds), RiskLevel::Low);
    }

    #[test]
    fn test_risk_score_automated() {
        let features = CommitFeatures {
            is_automated: true,
            ..Default::default()
        };
        let weights = Weights::default();
        let norm = NormalizationStats::default();
        let file_risk = FileRiskSignals::default();
        let score = calculate_risk(&features, &weights, &norm, &file_risk);
        assert_eq!(score, 0.05);
    }

    #[test]
    fn test_risk_score_fix() {
        let features = CommitFeatures {
            is_fix: true,
            ..Default::default()
        };
        let weights = Weights::default();
        let norm = NormalizationStats::default();
        let file_risk = FileRiskSignals::default();
        let score = calculate_risk(&features, &weights, &norm, &file_risk);
        // fix contributes 0.12, exp (inverted) contributes 0.05 => 0.17 total
        assert!(
            (0.15..=0.19).contains(&score),
            "expected ~0.17, got {score}"
        );
    }

    #[test]
    fn test_truncate_message() {
        assert_eq!(truncate_message("Short message"), "Short message");
        assert_eq!(truncate_message("Line 1\nLine 2"), "Line 1");
        let long = "a".repeat(100);
        let truncated = truncate_message(&long);
        assert!(truncated.ends_with("..."));
        assert!(truncated.len() <= 80);
    }

    #[test]
    fn test_truncate_message_multibyte_utf8() {
        // 81 bytes with multi-byte chars: 77 ASCII + 2-byte e-acute at byte 78
        let mut msg = "a".repeat(77);
        msg.push('\u{00e9}'); // 2 bytes, total 79
        msg.push_str("zzz"); // total 82 bytes, > 80
        let result = truncate_message(&msg);
        assert!(result.ends_with("..."));
        // Must not panic from slicing mid-character
    }

    #[test]
    fn test_recommendations_bug_fix() {
        let features = CommitFeatures {
            is_fix: true,
            ..Default::default()
        };
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_recommendations(&features, 0.3, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("Bug fix")));
    }

    #[test]
    fn test_recommendations_high_risk() {
        let features = CommitFeatures::default();
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_recommendations(&features, 0.75, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("HIGH RISK")));
    }

    #[test]
    fn test_recommendations_low_risk() {
        let features = CommitFeatures::default();
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_recommendations(&features, 0.1, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("Low risk")));
    }

    /// The commit type comes from the subject before it is cut to 80
    /// characters. Here the cut removes `): ` of a long scope, and the rest
    /// has the word "error".
    #[test]
    fn test_fix_detection_reads_the_whole_subject() {
        let subject = format!("perf(error-{}): reduce the latency", "handling-".repeat(8));
        assert!(subject.len() > 80);
        assert!(!truncate_message(&subject).contains("): "));
        let commit = crate::git::Commit {
            sha: "abc".to_string(),
            author: "A".to_string(),
            email: "a@example.com".to_string(),
            timestamp: 0,
            commit_time: 0,
            message: subject.clone(),
            files: Vec::new(),
        };
        let from_history = commits_to_raw_commits(&[commit]).unwrap();
        assert!(!from_history[0].features.is_fix);
        let log = format!("abc|A|2024-01-15T10:30:00+00:00|{subject}\n1\t1\ta.rs\n");
        let from_log = parse_git_log(&log).unwrap();
        assert!(!from_log[0].features.is_fix);
    }

    #[test]
    fn test_parse_git_log_empty() {
        let result = parse_git_log("").unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn test_parse_git_log_single_commit() {
        let log = "abc123|John Doe|2024-01-15T10:30:00+00:00|Fix bug in parser\n\
                   10\t5\tsrc/parser.rs\n\
                   3\t1\ttests/parser_test.rs\n";
        let commits = parse_git_log(log).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].features.commit_hash, "abc123");
        assert_eq!(commits[0].features.author, "John Doe");
        assert_eq!(commits[0].features.lines_added, 13);
        assert_eq!(commits[0].features.lines_deleted, 6);
        assert_eq!(commits[0].features.num_files, 2);
        assert!(commits[0].features.is_fix);
    }

    #[test]
    fn test_normalization_stats() {
        let commits = vec![
            CommitFeatures {
                lines_added: 10,
                lines_deleted: 5,
                num_files: 2,
                entropy: 0.5,
                ..Default::default()
            },
            CommitFeatures {
                lines_added: 100,
                lines_deleted: 50,
                num_files: 10,
                entropy: 2.0,
                ..Default::default()
            },
        ];
        let norm = calculate_normalization_stats(&commits);
        assert!(norm.max_lines_added >= 10);
        assert!(norm.max_entropy >= 0.5);
    }
}

// ============================================================================
// Diff Analysis - Branch diff risk for PR review
// ============================================================================

/// Result of analyzing a branch diff.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffResult {
    pub generated_at: Timestamp,
    pub source_branch: String,
    pub target_branch: String,
    pub merge_base: String,
    pub score: f64,
    pub level: RiskLevel,
    pub lines_added: i32,
    pub lines_deleted: i32,
    pub files_modified: i32,
    pub commits: i32,
    pub factors: HashMap<String, f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
    pub file_risk: FileRiskSignals,
}

impl Analyzer {
    /// Analyze the diff between current branch and target branch.
    /// If target is empty, auto-detects the default branch (main/master).
    /// `repo_path` is a repository or a directory in one. The risk is that of
    /// the commits and the files that change the directory.
    pub fn analyze_diff(&self, repo_path: &Path, target: Option<&str>) -> Result<DiffResult> {
        // Get current branch name
        let source_branch = get_current_branch(repo_path)?;

        // Auto-detect target if not specified
        let target_branch = match target {
            Some(t) => t.to_string(),
            None => detect_default_branch(repo_path)?,
        };

        // Find merge-base
        let merge_base = get_merge_base(repo_path, &target_branch, "HEAD")?;

        // Get diff stats
        let (lines_added, lines_deleted, files_modified) = get_diff_stats(repo_path, &merge_base)?;

        // Count commits between merge-base and HEAD
        let commit_count = get_commit_count(repo_path, &merge_base)?;

        // Get lines per file for entropy calculation
        let lines_per_file = get_lines_per_file(repo_path, &merge_base)?;
        let entropy = calculate_entropy(&lines_per_file);

        // Compute file-level risk signals for the diff's files
        let diff_files: Vec<String> = lines_per_file.keys().cloned().collect();

        // Build churn data from full repo history for touched files
        let repo = GitRepo::open(repo_path)?;
        let history = repo.file_churn(&diff_files)?;
        let file_churn: HashMap<String, FileChurnData> = history
            .iter()
            .map(|(path, entry)| {
                let commit_count = entry.commit_count();
                (path.clone(), FileChurnData { commit_count })
            })
            .collect();
        let max_churn_count = file_churn
            .values()
            .map(|c| c.commit_count)
            .max()
            .unwrap_or(1);
        let file_profiles = compute_file_risk_profiles(
            repo_path,
            &repo.blamer()?,
            &diff_files,
            &file_churn,
            max_churn_count,
        );

        let file_risk = if diff_files.is_empty() {
            FileRiskSignals::default()
        } else {
            aggregate_file_risk(&file_profiles, &diff_files)
        };

        // Use fixed thresholds for diff analysis (sensible PR size limits)
        let norm = diff_normalization();

        // Build features for risk calculation
        let features = CommitFeatures {
            lines_added,
            lines_deleted,
            num_files: files_modified,
            entropy,
            unique_changes: commit_count,
            num_developers: developers_before(&repo, &merge_base, &history)?,
            author_experience: experience_before(&repo, &merge_base)?,
            is_fix: false,
            is_automated: false,
            ..Default::default()
        };

        // Calculate risk score
        let score = calculate_risk(&features, &self.weights, &norm, &file_risk);
        let thresholds = RiskThresholds::default();
        let level = get_risk_level(score, &thresholds);

        // Build contributing factors. A diff is not a fix or a feature, and
        // its `unique_changes` are its commits.
        let factors: HashMap<String, f64> =
            risk_factors(&features, &self.weights, &norm, &file_risk)
                .into_iter()
                .filter(|(name, _)| *name != "fix")
                .map(|(name, value)| match name {
                    "unique_changes" => ("commits".to_string(), value),
                    _ => (name.to_string(), value),
                })
                .collect();

        // Generate recommendations
        let recommendations = generate_diff_recommendations(
            lines_added,
            lines_deleted,
            files_modified,
            commit_count,
            score,
            &factors,
            &file_risk,
        );

        Ok(DiffResult {
            generated_at: Timestamp::now(),
            source_branch,
            target_branch,
            merge_base,
            score,
            level,
            lines_added,
            lines_deleted,
            files_modified,
            commits: commit_count,
            factors,
            recommendations,
            file_risk,
        })
    }
}

/// Fixed thresholds for branch diff analysis.
/// These represent sensible PR size limits where exceeding them indicates high risk.
fn diff_normalization() -> NormalizationStats {
    NormalizationStats {
        max_lines_added: 400,   // PRs > 400 lines are hard to review
        max_lines_deleted: 200, // Large deletions warrant attention
        max_num_files: 15,      // PRs touching > 15 files are risky
        max_unique_changes: 10, // > 10 commits suggests scope creep
        max_num_developers: 3,  // Multiple authors can indicate coordination issues
        max_author_experience: 100,
        max_entropy: 3.0, // Lower threshold - scattered changes are risky
        max_file_complexity: 15.0,
        max_file_churn: 1.0,
    }
}

fn get_current_branch(repo_path: &Path) -> Result<String> {
    let repo = GitRepo::open(repo_path)?;
    repo.current_branch()
}

pub(crate) fn detect_default_branch(repo_path: &Path) -> Result<String> {
    let repo = GitRepo::open(repo_path)?;
    // Try main first
    for branch in ["main", "master", "origin/main", "origin/master"] {
        if repo.ref_exists(branch) {
            return Ok(branch.to_string());
        }
    }

    Err(crate::core::Error::git(
        "Could not detect default branch (main/master)",
    ))
}

fn get_merge_base(repo_path: &Path, ref1: &str, ref2: &str) -> Result<String> {
    let repo = GitRepo::open(repo_path)?;
    repo.merge_base(ref1, ref2)
}

fn get_diff_stats(repo_path: &Path, merge_base: &str) -> Result<(i32, i32, i32)> {
    let repo = GitRepo::open(repo_path)?;
    let changes = repo.diff_stats(merge_base, "HEAD")?;

    let mut added = 0i32;
    let mut deleted = 0i32;

    for change in &changes {
        added += change.additions as i32;
        deleted += change.deletions as i32;
    }

    Ok((added, deleted, changes.len() as i32))
}

fn get_commit_count(repo_path: &Path, merge_base: &str) -> Result<i32> {
    let repo = GitRepo::open(repo_path)?;
    repo.commit_count(merge_base, "HEAD")
}

fn get_lines_per_file(repo_path: &Path, merge_base: &str) -> Result<HashMap<String, i32>> {
    let repo = GitRepo::open(repo_path)?;
    let changes = repo.diff_stats(merge_base, "HEAD")?;

    let mut result = HashMap::new();
    for change in changes {
        let path_str = change.path.to_string_lossy().to_string();
        let lines = change.additions as i32 + change.deletions as i32;
        result.insert(path_str, lines);
    }

    Ok(result)
}

/// The number of people who changed the files before the branch.
fn developers_before(
    repo: &GitRepo,
    merge_base: &str,
    history: &HashMap<String, FileChurnEntry>,
) -> Result<i32> {
    let branch: HashSet<String> = repo
        .commits_between(merge_base, "HEAD")?
        .into_iter()
        .collect();
    let developers: HashSet<&str> = history
        .values()
        .flat_map(|entry| &entry.commits)
        .filter(|(sha, _)| !branch.contains(*sha))
        .map(|(_, author)| author.as_str())
        .collect();
    Ok(developers.len() as i32)
}

/// The number of commits before the branch of its author. A branch of more
/// than one author has the value of the author with the fewest commits.
fn experience_before(repo: &GitRepo, merge_base: &str) -> Result<i32> {
    let before = repo.commits_by_author(merge_base)?;
    let branch = repo.commits_by_author(&format!("{merge_base}..HEAD"))?;
    Ok(branch
        .keys()
        .map(|author| before.get(author).copied().unwrap_or(0))
        .min()
        .unwrap_or(0))
}

fn generate_diff_recommendations(
    lines_added: i32,
    lines_deleted: i32,
    files_modified: i32,
    commits: i32,
    score: f64,
    factors: &HashMap<String, f64>,
    file_risk: &FileRiskSignals,
) -> Vec<String> {
    let mut recs = Vec::new();

    if lines_added > 400 {
        recs.push(format!(
            "Large PR with {} lines added - consider splitting into smaller changes",
            lines_added
        ));
    }

    if lines_deleted > 200 {
        recs.push(format!(
            "Large deletion of {} lines - ensure no accidental removals",
            lines_deleted
        ));
    }

    if files_modified > 15 {
        recs.push(format!(
            "PR touches {} files - may be difficult to review thoroughly",
            files_modified
        ));
    }

    if commits > 10 {
        recs.push(format!(
            "PR contains {} commits - consider squashing or splitting",
            commits
        ));
    }

    if factors.get("entropy").copied().unwrap_or(0.0) > 0.15 {
        recs.push(
            "Changes scattered across many files - ensure they're logically related".to_string(),
        );
    }

    if file_risk.max_complexity > HIGH_COMPLEXITY_THRESHOLD {
        recs.push("Touches high-complexity files - ensure thorough test coverage".to_string());
    }

    if file_risk.max_churn > HIGH_CHURN_THRESHOLD {
        recs.push(
            "Touches historically volatile files - changes here often introduce bugs".to_string(),
        );
    }

    if file_risk.ownership_diffusion > HIGH_DIFFUSION_THRESHOLD {
        recs.push(
            "Touches files with diffuse ownership (no clear owner) - ensure someone takes responsibility for review".to_string(),
        );
    }

    if score >= 0.7 {
        recs.push(
            "HIGH RISK: Consider extra review scrutiny and comprehensive testing".to_string(),
        );
    } else if score >= 0.5 {
        recs.push("Elevated risk: Add additional reviewers or testing".to_string());
    }

    if recs.is_empty() {
        recs.push("PR is well-scoped - standard review process recommended".to_string());
    }

    recs
}

#[cfg(test)]
mod diff_tests {
    use super::*;

    #[test]
    fn test_diff_normalization() {
        let norm = diff_normalization();
        assert_eq!(norm.max_lines_added, 400);
        assert_eq!(norm.max_lines_deleted, 200);
        assert_eq!(norm.max_num_files, 15);
        assert_eq!(norm.max_unique_changes, 10);
    }

    #[test]
    fn test_diff_recommendations_large_pr() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_diff_recommendations(500, 50, 5, 3, 0.4, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("Large PR")));
    }

    #[test]
    fn test_diff_recommendations_many_files() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_diff_recommendations(100, 50, 20, 3, 0.4, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("touches")));
    }

    #[test]
    fn test_diff_recommendations_many_commits() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_diff_recommendations(100, 50, 5, 15, 0.4, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("commits")));
    }

    #[test]
    fn test_diff_recommendations_high_risk() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_diff_recommendations(100, 50, 5, 3, 0.75, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("HIGH RISK")));
    }

    #[test]
    fn test_diff_recommendations_low_risk() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals::default();
        let recs = generate_diff_recommendations(50, 20, 3, 2, 0.2, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("well-scoped")));
    }

    #[test]
    fn test_file_risk_signals_serialization() {
        let signals = FileRiskSignals {
            max_complexity: 12.5,
            max_churn: 0.8,
            ownership_diffusion: 0.75,
        };
        let json = serde_json::to_string(&signals).unwrap();
        let deserialized: FileRiskSignals = serde_json::from_str(&json).unwrap();
        assert!((deserialized.max_complexity - 12.5).abs() < f64::EPSILON);
        assert!((deserialized.max_churn - 0.8).abs() < f64::EPSILON);
        assert!((deserialized.ownership_diffusion - 0.75).abs() < f64::EPSILON);
    }

    #[test]
    fn test_file_risk_signals_default() {
        let signals = FileRiskSignals::default();
        assert_eq!(signals.max_complexity, 0.0);
        assert_eq!(signals.max_churn, 0.0);
        assert_eq!(signals.ownership_diffusion, 0.0);
    }

    #[test]
    fn test_aggregate_file_risk() {
        let mut profiles = HashMap::new();
        profiles.insert(
            "a.rs".to_string(),
            FileRiskProfile {
                avg_cyclomatic: 15.0,
                churn_score: 0.9,
                ownership_concentration: Some(0.85), // diffusion = 0.15
            },
        );
        profiles.insert(
            "b.rs".to_string(),
            FileRiskProfile {
                avg_cyclomatic: 5.0,
                churn_score: 0.3,
                ownership_concentration: Some(0.5), // diffusion = 0.5
            },
        );

        let touched = vec!["a.rs".to_string(), "b.rs".to_string()];
        let signals = aggregate_file_risk(&profiles, &touched);

        assert!((signals.max_complexity - 15.0).abs() < f64::EPSILON);
        assert!((signals.max_churn - 0.9).abs() < f64::EPSILON);
        // max diffusion = 1 - 0.5 = 0.5 (from b.rs, the more diffusely-owned file)
        assert!((signals.ownership_diffusion - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_diff_recommendations_high_complexity() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals {
            max_complexity: 15.0,
            ..Default::default()
        };
        let recs = generate_diff_recommendations(50, 20, 3, 2, 0.2, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("high-complexity")));
    }

    #[test]
    fn test_diff_recommendations_diffuse_ownership() {
        let factors = HashMap::new();
        let file_risk = FileRiskSignals {
            ownership_diffusion: 0.8,
            ..Default::default()
        };
        let recs = generate_diff_recommendations(50, 20, 3, 2, 0.2, &factors, &file_risk);
        assert!(recs.iter().any(|r| r.contains("diffuse ownership")));
    }
}
