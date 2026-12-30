//! Defect prediction analyzer using PMAT-weighted metrics.
//!
//! Predicts defect probability based on:
//! - Churn: How frequently the file changes (from git history)
//! - Complexity: the largest cyclomatic complexity of a function in the file
//!   (from complexity::Analyzer), on the percentile scale of one function
//! - Duplication: the lines of the file in a clone pair, divided by the lines
//!   of the file (from the same duplicates::Analyzer as `omen clones`)
//! - Coupling: Afferent coupling (from graph::Analyzer edge analysis)
//! - Ownership: Contributor diffusion (Bird et al. 2011, from git history)

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::analyzers::{complexity, duplicates, graph};
use crate::core::{percentile, AnalysisContext, Analyzer as AnalyzerTrait, Result, RowFilter};

/// Risk level categories (PMAT-compatible).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Low,    // < 0.3
    Medium, // 0.3 - 0.7
    High,   // >= 0.7
}

impl RiskLevel {
    fn from_probability(prob: f32) -> Self {
        if prob >= 0.7 {
            RiskLevel::High
        } else if prob >= 0.3 {
            RiskLevel::Medium
        } else {
            RiskLevel::Low
        }
    }
}

/// PMAT weights for defect prediction factors.
/// Based on empirical research + ownership research (Bird et al. 2011).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Weights {
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub churn: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub complexity: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub duplication: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub coupling: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub ownership: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            churn: 0.30,
            complexity: 0.25,
            duplication: 0.20,
            coupling: 0.10,
            ownership: 0.15,
        }
    }
}

/// The precomputed inputs every file's score is derived from.
struct ScoringInputs<'a> {
    complexity_data: &'a HashMap<String, FileComplexity>,
    /// file -> the number of its lines in a clone pair
    duplication_data: &'a HashMap<String, usize>,
    coupling_data: &'a HashMap<String, (f32, f32)>,
    git_metrics: &'a HashMap<PathBuf, (usize, usize)>,
    /// Window width used to normalize churn into a per-30-day rate.
    window_days: u32,
}

/// The complexity of one file.
#[derive(Debug, Clone, Copy, Default)]
struct FileComplexity {
    total_cyclomatic: u32,
    total_cognitive: u32,
    max_cyclomatic: u32,
}

/// Git-derived inputs for one analysis run.
struct GitMetrics {
    /// file -> (commit count, distinct contributors)
    per_file: HashMap<PathBuf, (usize, usize)>,
    commits_matched: usize,
    /// Days between the oldest and newest matched commit, which is the real
    /// width of an all-history window.
    observed_span_days: u32,
}

/// Configuration for defect analyzer.
#[derive(Debug, Clone)]
pub struct Config {
    pub weights: Weights,
    pub churn_days: u32,
    pub max_file_size: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            weights: Weights::default(),
            churn_days: 30,
            max_file_size: 0, // No limit
        }
    }
}

/// Defect prediction analyzer using PMAT weights.
pub struct Analyzer {
    config: Config,
    precomputed_complexity: Option<complexity::Analysis>,
    precomputed_duplicates: Option<duplicates::Analysis>,
    precomputed_graph: Option<graph::Analysis>,
    /// Finds the clones when no analysis is precomputed.
    duplicates: duplicates::Analyzer,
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
            precomputed_complexity: None,
            precomputed_duplicates: None,
            precomputed_graph: None,
            duplicates: duplicates::Analyzer::new(),
        }
    }

    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    /// Build from the loaded configuration, so every entry point -- the
    /// subcommand, `omen all`, `report generate`, `score` -- uses the same
    /// window rather than the default.
    pub fn from_config(config: &crate::config::Config) -> Self {
        let mut analyzer = Self::new().with_churn_days(config.defect.since.days());
        analyzer.duplicates = duplicates::Analyzer::from_config(config);
        analyzer
    }

    pub fn with_churn_days(mut self, days: u32) -> Self {
        self.config.churn_days = days;
        self
    }

    /// The clone analyzer that gives the duplication factor.
    pub fn with_duplicates(mut self, duplicates: duplicates::Analyzer) -> Self {
        self.duplicates = duplicates;
        self
    }

    pub fn with_weights(mut self, weights: Weights) -> Self {
        self.config.weights = weights;
        self
    }

    pub fn with_precomputed_complexity(mut self, analysis: complexity::Analysis) -> Self {
        self.precomputed_complexity = Some(analysis);
        self
    }

    pub fn with_precomputed_duplicates(mut self, analysis: duplicates::Analysis) -> Self {
        self.precomputed_duplicates = Some(analysis);
        self
    }

    pub fn with_precomputed_graph(mut self, analysis: graph::Analysis) -> Self {
        self.precomputed_graph = Some(analysis);
        self
    }

    /// Compute complexity data from complexity::Analyzer.
    fn compute_complexity_data(
        &self,
        ctx: &AnalysisContext<'_>,
    ) -> HashMap<String, FileComplexity> {
        if let Some(analysis) = &self.precomputed_complexity {
            complexity_per_file(analysis)
        } else if let Ok(analysis) = complexity::Analyzer::new().analyze(ctx) {
            complexity_per_file(&analysis)
        } else {
            HashMap::new()
        }
    }

    /// Compute, for each file, the number of its lines in a clone pair.
    fn compute_duplication_data(&self, ctx: &AnalysisContext<'_>) -> HashMap<String, usize> {
        if let Some(analysis) = &self.precomputed_duplicates {
            duplicated_lines_per_file(analysis)
        } else if let Ok(analysis) = self.duplicates.analyze(ctx) {
            duplicated_lines_per_file(&analysis)
        } else {
            HashMap::new()
        }
    }

    /// Compute coupling data from graph::Analyzer.
    /// Returns a map of file path -> (afferent_coupling, efferent_coupling).
    fn compute_coupling_data(&self, ctx: &AnalysisContext<'_>) -> HashMap<String, (f32, f32)> {
        let mut data = HashMap::new();

        let mut collect = |analysis: &graph::Analysis| {
            // Count incoming and outgoing edges per node
            let mut incoming: HashMap<String, usize> = HashMap::new();
            let mut outgoing: HashMap<String, usize> = HashMap::new();

            for edge in &analysis.edges {
                *outgoing.entry(edge.from.clone()).or_insert(0) += 1;
                *incoming.entry(edge.to.clone()).or_insert(0) += 1;
            }

            // Collect all nodes
            let mut nodes: HashSet<String> = HashSet::new();
            for node in &analysis.nodes {
                nodes.insert(node.file.clone());
            }

            // Calculate coupling for each node
            for node in nodes {
                let ca = *incoming.get(&node).unwrap_or(&0) as f32;
                let ce = *outgoing.get(&node).unwrap_or(&0) as f32;
                data.insert(node, (ca, ce));
            }
        };
        if let Some(analysis) = &self.precomputed_graph {
            collect(analysis);
        } else if let Ok(analysis) = graph::Analyzer::new().analyze(ctx) {
            collect(&analysis);
        }

        data
    }

    /// The window width in days actually used, which for all-history is the
    /// span the repository really covers rather than the sentinel.
    ///
    /// Without this, 20 commits spread over ten years would score the same as
    /// 20 in a month.
    fn effective_window_days(&self, observed_span_days: u32) -> u32 {
        match self.config.churn_days {
            u32::MAX => observed_span_days.max(1),
            0 => 1,
            days => days,
        }
    }

    /// Commits per 30 days, so a window other than the default 30 does not
    /// silently inflate or deflate the churn factor.
    fn monthly_commit_rate(&self, commit_count: usize, window_days: u32) -> f32 {
        commit_count as f32 * 30.0 / window_days.max(1) as f32
    }

    /// Pre-compute git metrics (churn and ownership) for all files at once.
    /// Returns a map of file path -> (commit_count, contributor_count).
    fn compute_git_metrics(&self, ctx: &AnalysisContext<'_>) -> Result<GitMetrics> {
        let mut result = HashMap::new();
        let mut observed_span_days = 0;

        let since = self.since();
        // A git failure is a real failure. Swallowing it would put every file
        // at churn 0 while the output still looked like a full prediction --
        // the very shape of bug this analyzer was fixed for.
        let commits_matched;
        {
            let commits = ctx.git_log_with_stats(Some(&since), None)?;
            commits_matched = commits.len();
            if let (Some(newest), Some(oldest)) = (
                commits.iter().map(|c| c.commit_time).max(),
                commits.iter().map(|c| c.commit_time).min(),
            ) {
                observed_span_days = ((newest - oldest) / 86_400).max(0) as u32;
            }
            // Build per-file metrics from the single git log call
            let mut file_commits: HashMap<PathBuf, usize> = HashMap::new();
            let mut file_contributors: HashMap<PathBuf, HashSet<String>> = HashMap::new();

            for commit in &commits {
                for file_stat in &commit.files {
                    *file_commits.entry(file_stat.path.clone()).or_insert(0) += 1;
                    file_contributors
                        .entry(file_stat.path.clone())
                        .or_default()
                        .insert(commit.author.clone());
                }
            }

            // Convert to final format
            for (path, commit_count) in file_commits {
                let contributor_count = file_contributors.get(&path).map(|s| s.len()).unwrap_or(0);
                result.insert(path, (commit_count, contributor_count));
            }
        }

        Ok(GitMetrics {
            per_file: result,
            commits_matched,
            observed_span_days,
        })
    }

    /// The churn window as a relative duration string. The git layer anchors
    /// it at the analyzed revision's own date.
    fn since(&self) -> String {
        if self.config.churn_days == u32::MAX {
            return "all".to_string();
        }
        format!("{} days", self.config.churn_days)
    }

    /// Get file metrics for defect prediction.
    /// Uses pre-computed data from other analyzers when available.
    fn get_file_metrics(
        &self,
        ctx: &AnalysisContext<'_>,
        path: &std::path::Path,
        file_path: &str,
        inputs: &ScoringInputs<'_>,
    ) -> FileMetrics {
        let ScoringInputs {
            complexity_data,
            duplication_data,
            coupling_data,
            git_metrics,
            window_days,
        } = inputs;
        let window_days = *window_days;
        let mut metrics = FileMetrics {
            file_path: file_path.to_string(),
            ..Default::default()
        };

        // Get churn and ownership from pre-computed git metrics
        let file_pathbuf = PathBuf::from(file_path);
        if let Some(&(commit_count, contributor_count)) = git_metrics.get(&file_pathbuf) {
            // Normalize churn as a monthly rate (~20 commits/month = high
            // churn), so the score means the same thing at any window width.
            metrics.churn_score =
                (self.monthly_commit_rate(commit_count, window_days) / 20.0).min(1.0);
            metrics.ownership_diffusion = contributor_count as f32;
        }

        // The line count comes from the same content as the clone ranges: the
        // commit of `--ref`, or else the checkout.
        if let Ok(content) = ctx.read_file(path) {
            metrics.lines_of_code = String::from_utf8_lossy(&content).lines().count();
        }

        // Use pre-computed complexity data if available, otherwise estimate from LOC
        if let Some(file_complexity) = complexity_data.get(file_path) {
            metrics.cyclomatic_complexity = file_complexity.total_cyclomatic;
            metrics.cognitive_complexity = file_complexity.total_cognitive;
            // `COMPLEXITY_PERCENTILES` is a scale for one function, not for
            // the sum of the functions of a file.
            metrics.complexity = file_complexity.max_cyclomatic as f32;
            metrics.uses_estimated_complexity = false;
        } else {
            // Fall back to LOC-based estimate
            metrics.complexity = (metrics.lines_of_code as f32 / 30.0).min(50.0);
            metrics.uses_estimated_complexity = true;
        }

        // Use pre-computed duplication data if available
        if let Some(&lines) = duplication_data.get(file_path) {
            metrics.duplicate_ratio = (lines as f32 / metrics.lines_of_code.max(1) as f32).min(1.0);
        }

        // Use pre-computed coupling data if available
        if let Some(&(afferent, efferent)) = coupling_data.get(file_path) {
            metrics.afferent_coupling = afferent;
            metrics.efferent_coupling = efferent;
        }

        metrics
    }

    /// Calculate defect probability from metrics.
    fn calculate_probability(&self, metrics: &FileMetrics) -> f32 {
        let w = &self.config.weights;

        let churn_norm = normalize_churn(metrics.churn_score);
        let complexity_norm = normalize_complexity(metrics.complexity);
        let duplicate_norm = normalize_duplication(metrics.duplicate_ratio);
        let coupling_norm = normalize_coupling(metrics.afferent_coupling);
        let ownership_norm = normalize_ownership(metrics.ownership_diffusion);

        let raw_score = w.churn * churn_norm
            + w.complexity * complexity_norm
            + w.duplication * duplicate_norm
            + w.coupling * coupling_norm
            + w.ownership * ownership_norm;

        sigmoid(raw_score)
    }

    /// Calculate confidence based on data availability.
    fn calculate_confidence(&self, metrics: &FileMetrics) -> f32 {
        let mut confidence = 1.0f32;

        // Reduce confidence for very small files
        if metrics.lines_of_code < 10 {
            confidence *= 0.5;
        } else if metrics.lines_of_code < 50 {
            confidence *= 0.8;
        }

        // Reduce confidence for very new files (no churn history)
        if metrics.churn_score == 0.0 {
            confidence *= 0.85;
        }

        // Reduce confidence when using LOC-based complexity estimate instead of
        // actual cyclomatic complexity from complexity::Analyzer
        if metrics.uses_estimated_complexity {
            confidence *= 0.85;
        }

        confidence.clamp(0.0, 1.0)
    }

    /// Generate recommendations based on metrics.
    fn generate_recommendations(&self, metrics: &FileMetrics, prob: f32) -> Vec<String> {
        let mut recs = Vec::new();

        if metrics.churn_score > 0.7 {
            recs.push(
                "High churn detected. Consider stabilizing with better test coverage.".to_string(),
            );
        }

        if metrics.complexity > 20.0 {
            recs.push("High complexity. Consider refactoring into smaller functions.".to_string());
        }

        if metrics.duplicate_ratio > 0.2 {
            recs.push("Significant code duplication. Extract common logic.".to_string());
        }

        // `complexity` is the largest cyclomatic complexity of one function, as
        // in the complexity factor. An estimate from the line count is not a
        // measure of control flow.
        if !metrics.uses_estimated_complexity && metrics.complexity > 15.0 {
            recs.push("Complex control flow. Simplify conditional logic.".to_string());
        }

        if metrics.ownership_diffusion >= 8.0 {
            recs.push(
                "High contributor diffusion. Consider establishing clearer ownership.".to_string(),
            );
        } else if metrics.ownership_diffusion >= 5.0 {
            recs.push(
                "Moderate contributor diffusion. Document ownership responsibilities.".to_string(),
            );
        }

        if prob > 0.8 {
            recs.push(
                "CRITICAL: Very high defect probability. Prioritize review and testing."
                    .to_string(),
            );
        } else if prob > 0.6 {
            recs.push("HIGH RISK: Schedule a code review and add comprehensive tests.".to_string());
        }

        if recs.is_empty() {
            recs.push("No immediate concerns. Continue monitoring metrics.".to_string());
        }

        recs
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "defect"
    }

    fn description(&self) -> &'static str {
        "Predict defect probability using PMAT-weighted metrics"
    }

    /// The coupling and the duplication of a file come from the other files.
    fn row_filter(&self) -> Option<RowFilter<Self::Output>> {
        Some(|analysis, selection| {
            analysis.files.retain(|row| selection.contains(&row.file));
            analysis.summary = summarize(&analysis.files);
        })
    }

    fn requires_git(&self) -> bool {
        true
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        if ctx.git_path.is_none() {
            return Err(crate::core::Error::git(
                "Defect analyzer requires a git repository",
            ));
        }

        // Pre-compute data from other analyzers (runs in parallel internally)
        let complexity_data = self.compute_complexity_data(ctx);
        let duplication_data = self.compute_duplication_data(ctx);
        let coupling_data = self.compute_coupling_data(ctx);

        // Pre-compute git metrics once for all files (single git log call)
        let git = self.compute_git_metrics(ctx)?;
        let window_days = self.effective_window_days(git.observed_span_days);
        let git_metrics = git.per_file;

        // Pre-filter files
        let valid_files: Vec<_> = ctx
            .files
            .iter()
            .filter(|path| {
                if self.config.max_file_size > 0 {
                    if let Ok(meta) = std::fs::metadata(path) {
                        return meta.len() as usize <= self.config.max_file_size;
                    }
                }
                true
            })
            .collect();

        let scoring_inputs = ScoringInputs {
            complexity_data: &complexity_data,
            duplication_data: &duplication_data,
            coupling_data: &coupling_data,
            git_metrics: &git_metrics,
            window_days,
        };

        // Process files in parallel
        let weights = &self.config.weights;
        let file_scores: Vec<FileScore> = valid_files
            .par_iter()
            .map(|path| {
                let file_path = path.strip_prefix(ctx.root).unwrap_or(path);
                let file_str = file_path.to_string_lossy();

                let metrics = self.get_file_metrics(ctx, path, &file_str, &scoring_inputs);
                let prob = self.calculate_probability(&metrics);
                let confidence = self.calculate_confidence(&metrics);
                let risk = RiskLevel::from_probability(prob);

                let contributing_factors = HashMap::from([
                    (
                        "churn".to_string(),
                        normalize_churn(metrics.churn_score) * weights.churn,
                    ),
                    (
                        "complexity".to_string(),
                        normalize_complexity(metrics.complexity) * weights.complexity,
                    ),
                    (
                        "duplication".to_string(),
                        normalize_duplication(metrics.duplicate_ratio) * weights.duplication,
                    ),
                    (
                        "coupling".to_string(),
                        normalize_coupling(metrics.afferent_coupling) * weights.coupling,
                    ),
                    (
                        "ownership".to_string(),
                        normalize_ownership(metrics.ownership_diffusion) * weights.ownership,
                    ),
                ]);

                let recommendations = self.generate_recommendations(&metrics, prob);

                FileScore {
                    file: file_str.to_string(),
                    probability: prob,
                    confidence,
                    risk_level: risk,
                    contributing_factors,
                    recommendations,
                }
            })
            .collect();

        let summary = summarize(&file_scores);
        let mut file_scores = file_scores;
        rank_files(&mut file_scores);
        Ok(Analysis {
            files: file_scores,
            summary,
            weights: self.config.weights.clone(),
            churn_window: ctx.churn_window(self.config.churn_days, git.commits_matched),
        })
    }
}

/// The numbers of the rows.
fn summarize(file_scores: &[FileScore]) -> Summary {
    let mut high_count = 0;
    let mut medium_count = 0;
    let mut low_count = 0;
    let mut total_prob = 0.0f32;

    for score in file_scores {
        total_prob += score.probability;
        match score.risk_level {
            RiskLevel::High => high_count += 1,
            RiskLevel::Medium => medium_count += 1,
            RiskLevel::Low => low_count += 1,
        }
    }

    let mut summary = Summary {
        total_files: file_scores.len(),
        high_risk_count: high_count,
        medium_risk_count: medium_count,
        low_risk_count: low_count,
        ..Default::default()
    };

    if !file_scores.is_empty() {
        summary.avg_probability = total_prob / file_scores.len() as f32;

        let mut probs: Vec<f32> = file_scores.iter().map(|f| f.probability).collect();
        probs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        summary.p50_probability = percentile(&probs, 50.0);
        summary.p95_probability = percentile(&probs, 95.0);
    }
    summary
}

/// Puts the file with the highest probability first. The path breaks a tie.
/// Thus the first page of the list has the files with the most risk.
fn rank_files(files: &mut [FileScore]) {
    files.sort_by(|left, right| {
        right
            .probability
            .total_cmp(&left.probability)
            .then_with(|| left.file.cmp(&right.file))
    });
}

/// Internal file metrics.
#[derive(Debug, Clone, Default)]
struct FileMetrics {
    #[allow(dead_code)]
    file_path: String,
    churn_score: f32,
    complexity: f32,
    duplicate_ratio: f32,
    afferent_coupling: f32,
    efferent_coupling: f32,
    lines_of_code: usize,
    cyclomatic_complexity: u32,
    #[allow(dead_code)]
    cognitive_complexity: u32,
    ownership_diffusion: f32,
    #[allow(dead_code)]
    ownership_concentration: f32,
    /// True when complexity is estimated from LOC rather than actual cyclomatic analysis.
    /// Used to reduce confidence in the prediction.
    uses_estimated_complexity: bool,
}

// Output types

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    pub files: Vec<FileScore>,
    pub summary: Summary,
    pub weights: Weights,
    /// The churn window these numbers came from. Defaulted so older
    /// serialized results still deserialize.
    #[serde(default)]
    pub churn_window: Option<crate::git::ChurnWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileScore {
    pub file: String,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub probability: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub confidence: f32,
    pub risk_level: RiskLevel,
    #[serde(serialize_with = "crate::core::decimal::f32_map_as_decimal")]
    pub contributing_factors: HashMap<String, f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub total_files: usize,
    pub high_risk_count: usize,
    pub medium_risk_count: usize,
    pub low_risk_count: usize,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub avg_probability: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub p50_probability: f32,
    #[serde(serialize_with = "crate::core::decimal::f32_as_decimal")]
    pub p95_probability: f32,
}

// PMAT-compatible CDF percentile tables for normalization

fn complexity_per_file(analysis: &complexity::Analysis) -> HashMap<String, FileComplexity> {
    analysis
        .files
        .iter()
        .map(|file| {
            let complexity = FileComplexity {
                total_cyclomatic: file.total_cyclomatic,
                total_cognitive: file.total_cognitive,
                max_cyclomatic: file
                    .functions
                    .iter()
                    .map(|function| function.metrics.cyclomatic)
                    .max()
                    .unwrap_or(0),
            };
            (file.file.clone(), complexity)
        })
        .collect()
}

/// The number of lines of each file in a clone pair. A line in more than one
/// pair counts once.
fn duplicated_lines_per_file(analysis: &duplicates::Analysis) -> HashMap<String, usize> {
    let mut ranges: HashMap<&str, Vec<(u32, u32)>> = HashMap::new();
    for clone in &analysis.clones {
        ranges
            .entry(&clone.file_a)
            .or_default()
            .push((clone.start_line_a, clone.end_line_a));
        ranges
            .entry(&clone.file_b)
            .or_default()
            .push((clone.start_line_b, clone.end_line_b));
    }
    ranges
        .into_iter()
        .map(|(file, mut file_ranges)| {
            file_ranges.sort_unstable();
            let mut lines = 0usize;
            let mut covered_to = 0u32;
            for (start, end) in file_ranges {
                let first = start.max(covered_to + 1);
                if end >= first {
                    lines += (end - first + 1) as usize;
                    covered_to = end;
                }
            }
            (file.to_string(), lines)
        })
        .collect()
}

const CHURN_PERCENTILES: &[[f32; 2]] = &[
    [0.0, 0.0],
    [0.1, 0.05],
    [0.2, 0.15],
    [0.3, 0.30],
    [0.4, 0.50],
    [0.5, 0.70],
    [0.6, 0.85],
    [0.7, 0.93],
    [0.8, 0.97],
    [1.0, 1.0],
];

const COMPLEXITY_PERCENTILES: &[[f32; 2]] = &[
    [1.0, 0.1],
    [2.0, 0.2],
    [3.0, 0.3],
    [5.0, 0.5],
    [7.0, 0.7],
    [10.0, 0.8],
    [15.0, 0.9],
    [20.0, 0.95],
    [30.0, 0.98],
    [50.0, 1.0],
];

const COUPLING_PERCENTILES: &[[f32; 2]] = &[
    [0.0, 0.1],
    [1.0, 0.3],
    [2.0, 0.5],
    [3.0, 0.7],
    [5.0, 0.8],
    [8.0, 0.9],
    [12.0, 0.95],
    [20.0, 1.0],
];

const OWNERSHIP_PERCENTILES: &[[f32; 2]] = &[
    [1.0, 0.1],   // Single owner = low risk
    [2.0, 0.3],   // 2 contributors = moderate
    [3.0, 0.5],   // 3 contributors = medium
    [5.0, 0.7],   // 5 contributors = elevated
    [8.0, 0.85],  // 8 contributors = high
    [12.0, 0.95], // 12+ contributors = very high
    [20.0, 1.0],  // 20+ contributors = maximum risk
];

/// Linear interpolation on CDF percentile tables.
fn interpolate_cdf(percentiles: &[[f32; 2]], value: f32) -> f32 {
    if value <= percentiles[0][0] {
        return percentiles[0][1];
    }
    if value >= percentiles[percentiles.len() - 1][0] {
        return percentiles[percentiles.len() - 1][1];
    }

    for i in 0..percentiles.len() - 1 {
        let (x1, y1) = (percentiles[i][0], percentiles[i][1]);
        let (x2, y2) = (percentiles[i + 1][0], percentiles[i + 1][1]);

        if value >= x1 && value <= x2 {
            let t = (value - x1) / (x2 - x1);
            return y1 + t * (y2 - y1);
        }
    }

    0.0
}

fn normalize_churn(raw_score: f32) -> f32 {
    interpolate_cdf(CHURN_PERCENTILES, raw_score)
}

fn normalize_complexity(raw_score: f32) -> f32 {
    interpolate_cdf(COMPLEXITY_PERCENTILES, raw_score)
}

fn normalize_duplication(raw_score: f32) -> f32 {
    raw_score.clamp(0.0, 1.0)
}

fn normalize_coupling(raw_score: f32) -> f32 {
    interpolate_cdf(COUPLING_PERCENTILES, raw_score)
}

fn normalize_ownership(contributors: f32) -> f32 {
    interpolate_cdf(OWNERSHIP_PERCENTILES, contributors)
}

/// Sigmoid transformation for probability calibration.
fn sigmoid(raw_score: f32) -> f32 {
    1.0 / (1.0 + (-10.0 * (raw_score - 0.5)).exp())
}

/// Calculate percentile from sorted values.
#[cfg(test)]
mod tests {
    use super::*;

    fn clone_pair(
        file_a: &str,
        lines_a: (u32, u32),
        file_b: &str,
        lines_b: (u32, u32),
    ) -> duplicates::Clone {
        duplicates::Clone {
            clone_type: duplicates::CloneType::Type2,
            similarity: 1.0,
            file_a: file_a.to_string(),
            file_b: file_b.to_string(),
            start_line_a: lines_a.0,
            end_line_a: lines_a.1,
            start_line_b: lines_b.0,
            end_line_b: lines_b.1,
            lines_a: (lines_a.1 - lines_a.0 + 1) as usize,
            lines_b: (lines_b.1 - lines_b.0 + 1) as usize,
            group_id: 1,
        }
    }

    /// A line in more than one clone pair counts once.
    #[test]
    fn test_duplicated_lines_count_each_line_once() {
        let analysis = duplicates::Analysis {
            clones: vec![
                clone_pair("a.go", (10, 19), "b.go", (10, 19)),
                clone_pair("a.go", (10, 19), "c.go", (1, 10)),
                clone_pair("d.go", (1, 10), "a.go", (15, 24)),
            ],
            groups: Vec::new(),
            summary: duplicates::AnalysisSummary::default(),
            total_files_scanned: 4,
            min_lines: 6,
            threshold: 0.9,
            lines_of_file: Default::default(),
        };
        let lines = duplicated_lines_per_file(&analysis);
        assert_eq!(lines["a.go"], 15);
        assert_eq!(lines["b.go"], 10);
        assert_eq!(lines["c.go"], 10);
        assert_eq!(lines["d.go"], 10);
    }

    /// The defect analyzer finds clones with the configuration of `clones`.
    #[test]
    fn test_from_config_uses_the_clone_configuration() {
        let mut config = crate::config::Config::default();
        config.duplicates.min_tokens = 77;
        config.duplicates.min_similarity = 0.95;
        let analyzer = Analyzer::from_config(&config);
        let clone_config = analyzer.duplicates.config();
        assert_eq!(clone_config.min_tokens, 77);
        assert_eq!(clone_config.similarity_threshold, 0.95);
    }

    fn function(cyclomatic: u32) -> complexity::FunctionResult {
        complexity::FunctionResult {
            name: "f".to_string(),
            start_line: 1,
            end_line: 2,
            is_test: false,
            metrics: complexity::Metrics {
                cyclomatic,
                ..Default::default()
            },
        }
    }

    /// The percentile table of the complexity factor is a scale for one
    /// function. A file with many small functions is not complex.
    #[test]
    fn test_complexity_metric_is_the_most_complex_function() {
        let analysis = complexity::Analysis {
            files: vec![complexity::FileResult {
                syntax_error: false,
                file: "a.go".to_string(),
                language: "go".to_string(),
                functions: vec![function(2), function(6), function(4)],
                total_cyclomatic: 12,
                total_cognitive: 9,
                avg_cyclomatic: 4.0,
                avg_cognitive: 3.0,
            }],
            summary: complexity::AnalysisSummary::default(),
        };
        let complexity_data = complexity_per_file(&analysis);
        let duplication_data = HashMap::from([("a.go".to_string(), 20usize)]);
        let coupling_data = HashMap::new();
        let git_metrics = HashMap::new();
        let root = tempfile::TempDir::new().unwrap();
        std::fs::write(root.path().join("a.go"), "line\n".repeat(40)).unwrap();
        let inputs = ScoringInputs {
            complexity_data: &complexity_data,
            duplication_data: &duplication_data,
            coupling_data: &coupling_data,
            git_metrics: &git_metrics,
            window_days: 30,
        };
        let config = crate::config::Config::default();
        let files = crate::core::FileSet::from_path(root.path(), &config).unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(root.path()));
        let metrics =
            Analyzer::new().get_file_metrics(&ctx, std::path::Path::new("a.go"), "a.go", &inputs);
        assert_eq!(metrics.complexity, 6.0);
        assert_eq!(metrics.cyclomatic_complexity, 12);
        assert_eq!(metrics.duplicate_ratio, 0.5);
    }

    fn score(file: &str, probability: f32) -> FileScore {
        FileScore {
            file: file.to_string(),
            probability,
            confidence: 0.85,
            risk_level: RiskLevel::from_probability(probability),
            contributing_factors: HashMap::from([("churn".to_string(), 0.239)]),
            recommendations: Vec::new(),
        }
    }

    #[test]
    fn test_files_are_in_the_order_of_the_probability_and_then_of_the_path() {
        let mut files = vec![
            score("a.rs", 0.1),
            score("c.rs", 0.7),
            score("b.rs", 0.7),
            score("d.rs", 0.9),
        ];
        rank_files(&mut files);
        let order: Vec<&str> = files.iter().map(|file| file.file.as_str()).collect();
        assert_eq!(order, ["d.rs", "b.rs", "c.rs", "a.rs"]);
    }

    #[test]
    fn test_json_has_the_decimal_of_each_weight_and_factor() {
        let weights = serde_json::to_value(Weights::default()).unwrap();
        for (name, weight) in weights.as_object().unwrap() {
            let text = weight.to_string();
            assert!(text.len() <= 4, "{name}: {text}");
        }
        let row = serde_json::to_value(score("a.rs", 0.3)).unwrap();
        assert_eq!(row["probability"].to_string(), "0.3");
        assert_eq!(row["confidence"].to_string(), "0.85");
        assert_eq!(row["contributing_factors"]["churn"].to_string(), "0.239");
    }

    #[test]
    fn test_with_precomputed_complexity() {
        let analysis = complexity::Analysis {
            files: Vec::new(),
            summary: complexity::AnalysisSummary::default(),
        };
        let analyzer = Analyzer::new().with_precomputed_complexity(analysis);

        assert!(analyzer.precomputed_complexity.is_some());
    }

    #[test]
    fn test_analyzer_creation() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "defect");
        assert!(analyzer.requires_git());
    }

    #[test]
    fn test_default_weights() {
        let weights = Weights::default();
        let total = weights.churn
            + weights.complexity
            + weights.duplication
            + weights.coupling
            + weights.ownership;
        assert!((total - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_risk_level_from_probability() {
        assert_eq!(RiskLevel::from_probability(0.8), RiskLevel::High);
        assert_eq!(RiskLevel::from_probability(0.7), RiskLevel::High);
        assert_eq!(RiskLevel::from_probability(0.5), RiskLevel::Medium);
        assert_eq!(RiskLevel::from_probability(0.3), RiskLevel::Medium);
        assert_eq!(RiskLevel::from_probability(0.2), RiskLevel::Low);
        assert_eq!(RiskLevel::from_probability(0.0), RiskLevel::Low);
    }

    #[test]
    fn test_normalize_churn() {
        assert!((normalize_churn(0.0) - 0.0).abs() < 0.001);
        assert!((normalize_churn(1.0) - 1.0).abs() < 0.001);
        assert!(normalize_churn(0.5) > 0.5); // Non-linear
    }

    #[test]
    fn test_normalize_complexity() {
        assert!((normalize_complexity(1.0) - 0.1).abs() < 0.001);
        assert!(normalize_complexity(10.0) > 0.7);
        assert!((normalize_complexity(50.0) - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_normalize_duplication() {
        assert_eq!(normalize_duplication(0.5), 0.5);
        assert_eq!(normalize_duplication(-0.1), 0.0);
        assert_eq!(normalize_duplication(1.5), 1.0);
    }

    #[test]
    fn test_normalize_ownership() {
        assert!(normalize_ownership(1.0) < 0.2); // Single owner = low risk
        assert!(normalize_ownership(5.0) > 0.5); // 5 contributors = elevated
        assert!(normalize_ownership(20.0) >= 0.99); // Many contributors = high risk
    }

    #[test]
    fn test_sigmoid() {
        assert!((sigmoid(0.5) - 0.5).abs() < 0.001);
        assert!(sigmoid(0.0) < 0.01);
        assert!(sigmoid(1.0) > 0.99);
    }

    #[test]
    fn test_percentile() {
        let values: Vec<f32> = vec![0.1, 0.2, 0.3, 0.4, 0.5];
        assert!((percentile(&values, 50.0) - 0.3).abs() < 0.001);
        assert!((percentile(&values, 0.0) - 0.1).abs() < 0.001);
        assert!((percentile(&values, 100.0) - 0.5).abs() < 0.001);
    }

    #[test]
    fn test_percentile_empty() {
        let values: Vec<f32> = vec![];
        assert!((percentile(&values, 50.0) - 0.0).abs() < 0.001);
    }

    #[test]
    fn test_interpolate_cdf() {
        // Test exact matches
        assert!((interpolate_cdf(CHURN_PERCENTILES, 0.0) - 0.0).abs() < 0.001);
        assert!((interpolate_cdf(CHURN_PERCENTILES, 1.0) - 1.0).abs() < 0.001);

        // Test interpolation
        let mid = interpolate_cdf(CHURN_PERCENTILES, 0.15);
        assert!(mid > 0.05 && mid < 0.15);
    }

    #[test]
    fn test_calculate_probability() {
        let analyzer = Analyzer::new();

        // Low risk file
        let low_risk = FileMetrics {
            churn_score: 0.1,
            complexity: 2.0,
            duplicate_ratio: 0.0,
            ownership_diffusion: 1.0,
            ..Default::default()
        };
        let prob = analyzer.calculate_probability(&low_risk);
        assert!(prob < 0.3);

        // High risk file
        let high_risk = FileMetrics {
            churn_score: 0.9,
            complexity: 30.0,
            duplicate_ratio: 0.5,
            ownership_diffusion: 10.0,
            ..Default::default()
        };
        let prob = analyzer.calculate_probability(&high_risk);
        assert!(prob > 0.7);
    }

    #[test]
    fn test_calculate_confidence() {
        let analyzer = Analyzer::new();

        // Full confidence
        let full = FileMetrics {
            lines_of_code: 100,
            churn_score: 0.5,
            afferent_coupling: 5.0,
            ..Default::default()
        };
        let conf = analyzer.calculate_confidence(&full);
        assert!(conf > 0.9);

        // Low confidence (small file, no history)
        let low = FileMetrics {
            lines_of_code: 5,
            churn_score: 0.0,
            ..Default::default()
        };
        let conf = analyzer.calculate_confidence(&low);
        assert!(conf < 0.5);
    }

    #[test]
    fn test_recommendations_high_churn() {
        let analyzer = Analyzer::new();
        let metrics = FileMetrics {
            churn_score: 0.8,
            ..Default::default()
        };
        let recs = analyzer.generate_recommendations(&metrics, 0.5);
        assert!(recs.iter().any(|r| r.contains("churn")));
    }

    #[test]
    fn test_recommendations_high_complexity() {
        let analyzer = Analyzer::new();
        let metrics = FileMetrics {
            complexity: 25.0,
            ..Default::default()
        };
        let recs = analyzer.generate_recommendations(&metrics, 0.5);
        assert!(recs.iter().any(|r| r.contains("complexity")));
    }

    /// The control-flow advice uses the same per-function maximum as the
    /// complexity factor, not the sum over the file.
    #[test]
    fn test_control_flow_advice_uses_the_function_maximum() {
        let analyzer = Analyzer::new();
        let advises = |metrics: &FileMetrics| {
            analyzer
                .generate_recommendations(metrics, 0.5)
                .iter()
                .any(|r| r.contains("Complex control flow"))
        };
        let many_small_functions = FileMetrics {
            cyclomatic_complexity: 40,
            complexity: 3.0,
            ..Default::default()
        };
        let one_branching_function = FileMetrics {
            cyclomatic_complexity: 16,
            complexity: 16.0,
            ..Default::default()
        };
        let estimated = FileMetrics {
            complexity: 16.0,
            uses_estimated_complexity: true,
            ..Default::default()
        };
        assert!(!advises(&many_small_functions));
        assert!(advises(&one_branching_function));
        assert!(!advises(&estimated));
    }

    /// With `--ref`, the line count of the duplication ratio comes from the
    /// same commit as the clone ranges, not from the checkout.
    #[test]
    fn test_duplication_reads_the_line_count_at_the_selected_commit() {
        let function = "package main\n\nfunc total(items []int) int {\n\tsum := 0\n\tfor _, item := range items {\n\t\tif item > 10 {\n\t\t\tsum += item * 2\n\t\t} else {\n\t\t\tsum += item\n\t\t}\n\t}\n\treturn sum\n}\n";
        let padding: String = (0..40).map(|i| format!("\nvar v{i} = {i}\n")).collect();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        std::fs::write(path.join("a.go"), format!("{function}{padding}")).unwrap();
        std::fs::write(path.join("b.go"), function.replace("total", "count")).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(path)
                .output()
                .expect("run git");
            assert!(output.status.success(), "git {args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test Author"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "add the functions"]);
        let commit = git(&["rev-parse", "HEAD"]).trim().to_string();

        let mut config = crate::config::Config::default();
        config.duplicates.min_tokens = 20;
        let duplication_of_a = || {
            let tree = crate::core::TreeSource::new(path, &commit).unwrap();
            let files = crate::core::FileSet::from_tree_source(&tree, &config).unwrap();
            let ctx = AnalysisContext::new(&files, &config, Some(path))
                .with_git_path(path)
                .with_content_source(std::sync::Arc::new(tree));
            let analysis = Analyzer::from_config(&config).analyze(&ctx).unwrap();
            analysis
                .files
                .iter()
                .find(|file| file.file == "a.go")
                .map(|file| file.contributing_factors["duplication"])
                .unwrap()
        };
        let with_checkout = duplication_of_a();
        std::fs::remove_file(path.join("a.go")).unwrap();
        let without_checkout = duplication_of_a();
        assert!(with_checkout > 0.0);
        assert_eq!(with_checkout, without_checkout);
    }

    #[test]
    fn test_recommendations_critical() {
        let analyzer = Analyzer::new();
        let metrics = FileMetrics::default();
        let recs = analyzer.generate_recommendations(&metrics, 0.85);
        assert!(recs.iter().any(|r| r.contains("CRITICAL")));
    }

    #[test]
    fn test_complexity_estimate_reasonable() {
        // Test that LOC-based complexity estimate produces reasonable values.
        // Using LOC/30 should give ~3.3 for 100 lines (not 2.0 from LOC/50).
        // This is still an estimate - actual cyclomatic complexity requires
        // integration with complexity::Analyzer.

        // 100 lines should estimate ~3.3 complexity
        let estimate_100 = (100.0_f32 / 30.0).min(50.0);
        assert!(
            (3.0..=4.0).contains(&estimate_100),
            "100 LOC should estimate 3-4 complexity, got {}",
            estimate_100
        );

        // 300 lines should estimate ~10 complexity
        let estimate_300 = (300.0_f32 / 30.0).min(50.0);
        assert!(
            (9.0..=11.0).contains(&estimate_300),
            "300 LOC should estimate ~10 complexity, got {}",
            estimate_300
        );

        // Very large files should cap at 50
        let estimate_large = (2000.0_f32 / 30.0).min(50.0);
        assert_eq!(estimate_large, 50.0, "Large files should cap at 50");
    }

    #[test]
    fn test_confidence_penalty_for_estimates() {
        let analyzer = Analyzer::new();

        // File with actual complexity data (hypothetical future state)
        let with_real_data = FileMetrics {
            lines_of_code: 100,
            churn_score: 0.5,
            afferent_coupling: 5.0,
            efferent_coupling: 3.0,
            duplicate_ratio: 0.1,
            uses_estimated_complexity: false,
            ..Default::default()
        };

        // File with estimated complexity (current state)
        let with_estimates = FileMetrics {
            lines_of_code: 100,
            churn_score: 0.5,
            afferent_coupling: 0.0, // No coupling data
            efferent_coupling: 0.0,
            duplicate_ratio: 0.0, // No clone data
            uses_estimated_complexity: true,
            ..Default::default()
        };

        let conf_real = analyzer.calculate_confidence(&with_real_data);
        let conf_estimated = analyzer.calculate_confidence(&with_estimates);

        // Estimated metrics should have lower confidence
        assert!(
            conf_estimated < conf_real,
            "Estimated metrics should have lower confidence: {} vs {}",
            conf_estimated,
            conf_real
        );
    }

    // --- Issue #496: churn must not depend on the wall clock ---------------

    /// A repo whose entire history predates any plausible wall clock, so a
    /// window measured from "now" matches nothing.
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
    fn test_churn_factor_is_non_zero_at_an_old_revision() {
        // The regression the issue asks for: analyzing a commit older than
        // the default window used to give every file a churn factor of zero,
        // making 0.30 of the model's weight a constant while the output
        // still looked like a full prediction.
        let temp = tempfile::tempdir().unwrap();
        init_old_repo(temp.path());

        let config = crate::config::Config::default();
        let files = crate::core::FileSet::from_path(temp.path(), &config).unwrap();
        let ctx = crate::core::AnalysisContext::new(&files, &config, Some(temp.path()))
            .with_git_path(temp.path());

        let analysis = Analyzer::new().analyze(&ctx).expect("defect analysis");

        let window = analysis
            .churn_window
            .as_ref()
            .expect("the window used should be reported");
        assert!(
            window.commits_matched > 0,
            "a 30-day window ending at the analyzed revision should match its \
             own commits, got {window:?}"
        );
        assert_eq!(window.days, Some(30));
        assert!(window.anchor_date.is_some());

        let scored = analysis
            .files
            .iter()
            .find(|f| f.file.ends_with("a.py"))
            .expect("a.py should be scored");
        let churn = scored
            .contributing_factors
            .get("churn")
            .copied()
            .unwrap_or(0.0);
        assert!(churn > 0.0, "churn factor was {churn}, expected non-zero");
    }

    #[test]
    fn test_churn_is_normalized_as_a_monthly_rate() {
        // Widening the window must not inflate the churn factor: 10 commits
        // in 30 days and 10 in 60 days are different rates.
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.monthly_commit_rate(10, 30), 10.0);
        assert_eq!(analyzer.monthly_commit_rate(10, 60), 5.0);
    }

    #[test]
    fn test_all_history_window_uses_the_span_actually_covered() {
        // Otherwise 20 commits over ten years would score like 20 in a month.
        let all = Analyzer::new().with_churn_days(u32::MAX);
        assert_eq!(all.effective_window_days(3650), 3650);
        assert_eq!(all.monthly_commit_rate(20, 3650), 20.0 * 30.0 / 3650.0);

        // A fixed window ignores the observed span.
        assert_eq!(
            Analyzer::new()
                .with_churn_days(30)
                .effective_window_days(3650),
            30
        );

        // Degenerate widths never divide by zero.
        assert_eq!(all.effective_window_days(0), 1);
        assert_eq!(
            Analyzer::new().with_churn_days(0).effective_window_days(0),
            1
        );
    }
}
