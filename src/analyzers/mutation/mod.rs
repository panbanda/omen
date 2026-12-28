//! Mutation testing analyzer.
//!
//! This module provides native AST-based mutation testing using tree-sitter.
//! It generates mutants from source code, executes tests against them, and
//! reports mutation scores.
//!
//! # Overview
//!
//! Mutation testing works by introducing small, deliberate changes (mutations)
//! to source code and checking if the test suite catches them. A mutation that
//! is detected by tests is "killed"; one that isn't is "survived".
//!
//! **Mutation Score** = Killed / (Killed + Survived)
//!
//! A higher mutation score indicates more effective tests.
//!
//! # Safety
//!
//! This module uses RAII guards to ensure source files are always restored
//! to their original state, even if a panic occurs during testing.

pub mod ci;
pub mod coverage;
pub mod equivalent;
mod executor;
mod generator;
pub mod ml_predictor;
mod mutant;
mod operator;
pub mod operators;
mod safety;
pub mod worker;

pub use executor::{
    detect_test_command, AsyncMutantExecutor, ExecutionResult, ExecutorConfig, MutantExecutor,
    ProgressCallback,
};
pub use generator::{filter_by_lines, filter_by_operators, MutantGenerator};
pub use mutant::{Mutant, MutantStatus, MutationResult};
pub use operator::{MutationOperator, OperatorRegistry};
pub use operators::{
    default_registry, fast_registry, full_registry, ArithmeticOperator, AssignmentOperator,
    BitwiseOperator, BoundaryOperator, ConditionalOperator, LiteralOperator, RelationalOperator,
    ReturnValueOperator, StatementOperator, UnaryOperator,
};
pub use safety::{
    has_uncommitted_changes, install_signal_handler, restore_active_mutations, write_in_place,
    MutationGuard,
};
pub use worker::{
    FileLockManager, ProgressUpdate, WorkItem, WorkQueue, WorkerPoolConfig, WorkerPoolHandle,
};

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Error, Result};

/// Mutation testing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MutationMode {
    /// The default operators: CRR, ROR, and AOR.
    #[default]
    All,
    /// ROR and AOR.
    Fast,
    /// Each operator, also the operators for one language.
    Thorough,
}

/// Mutation testing analyzer.
pub struct Analyzer {
    /// Enabled operator names. If the list is empty, the mode selects the operators.
    operators: Vec<String>,
    /// Test command to run.
    test_command: Option<String>,
    /// Timeout in seconds.
    timeout_secs: u64,
    /// Whether to only generate mutants (no execution).
    dry_run: bool,
    /// Minimum mutation score threshold for check mode.
    min_score: Option<f64>,
    /// Number of parallel workers (0 = auto-detect).
    jobs: usize,
    /// Path to coverage JSON for filtering.
    coverage_path: Option<PathBuf>,
    /// Incremental mode (only changed files).
    incremental: bool,
    /// Skip likely-equivalent mutants.
    skip_equivalent: bool,
    /// Mutation mode.
    mode: MutationMode,
    /// Output path for surviving mutants.
    output_survivors: Option<PathBuf>,
    /// Skip mutants predicted to be killed above this threshold.
    skip_predicted_threshold: Option<f64>,
    /// Trained ML predictor for filtering mutants.
    predictor: Option<ml_predictor::SurvivabilityPredictor>,
    /// Whether uncommitted target files may be mutated.
    allow_dirty: bool,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    /// Create a new mutation testing analyzer.
    pub fn new() -> Self {
        Self {
            operators: Vec::new(),
            test_command: None,
            timeout_secs: 30,
            dry_run: false,
            min_score: None,
            jobs: 0,
            coverage_path: None,
            incremental: false,
            skip_equivalent: false,
            mode: MutationMode::All,
            output_survivors: None,
            skip_predicted_threshold: None,
            predictor: None,
            allow_dirty: false,
        }
    }

    /// Set the enabled operators. They replace the operators of the mode.
    pub fn operators(mut self, operators: Vec<String>) -> Self {
        self.operators = operators;
        self
    }

    /// Set the test command.
    pub fn test_command(mut self, cmd: Option<String>) -> Self {
        self.test_command = cmd;
        self
    }

    /// Set the timeout.
    pub fn timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = secs;
        self
    }

    /// Enable dry-run mode (generate only, no execution).
    pub fn dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }

    /// Allow mutation testing on files with uncommitted changes.
    pub fn allow_dirty(mut self, allow: bool) -> Self {
        self.allow_dirty = allow;
        self
    }

    /// Set minimum score threshold.
    pub fn min_score(mut self, score: Option<f64>) -> Self {
        self.min_score = score;
        self
    }

    /// Set number of parallel workers (0 = auto-detect CPU count).
    pub fn jobs(mut self, jobs: usize) -> Self {
        self.jobs = jobs;
        self
    }

    /// Set path to coverage JSON file for filtering mutants.
    pub fn coverage_path(mut self, path: Option<PathBuf>) -> Self {
        self.coverage_path = path;
        self
    }

    /// Enable incremental mode (only test changed files).
    pub fn incremental(mut self, incremental: bool) -> Self {
        self.incremental = incremental;
        self
    }

    /// Enable skipping of likely-equivalent mutants.
    pub fn skip_equivalent(mut self, skip: bool) -> Self {
        self.skip_equivalent = skip;
        self
    }

    /// Set mutation mode.
    pub fn mode(mut self, mode: MutationMode) -> Self {
        self.mode = mode;
        self
    }

    /// Set output path for surviving mutants.
    pub fn output_survivors(mut self, path: Option<PathBuf>) -> Self {
        self.output_survivors = path;
        self
    }

    /// Set threshold for skipping mutants predicted to be killed.
    /// Mutants with kill probability >= threshold will be skipped.
    pub fn skip_predicted(mut self, threshold: Option<f64>) -> Self {
        self.skip_predicted_threshold = threshold;
        self
    }

    /// Set the ML predictor for filtering mutants.
    pub fn predictor(mut self, predictor: ml_predictor::SurvivabilityPredictor) -> Self {
        self.predictor = Some(predictor);
        self
    }

    /// The generator with the named operators. Without names, the mode selects
    /// the operators.
    fn generator(&self) -> Result<MutantGenerator> {
        let operators = if self.operators.is_empty() {
            self.get_registry().into_operators()
        } else {
            full_registry().select(&self.operators)?
        };
        Ok(MutantGenerator::new(operators))
    }

    /// Get the appropriate registry based on mutation mode.
    fn get_registry(&self) -> OperatorRegistry {
        match self.mode {
            MutationMode::All => default_registry(),
            MutationMode::Fast => fast_registry(),
            MutationMode::Thorough => full_registry(),
        }
    }

    /// Get effective number of workers.
    fn effective_jobs(&self) -> usize {
        if self.jobs == 0 {
            std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1)
        } else {
            self.jobs
        }
    }

    /// Generate mutants for all files without executing tests.
    pub fn generate_only(&self, ctx: &AnalysisContext<'_>) -> Result<Analysis> {
        let start = Instant::now();

        let generator = self.generator()?;
        let total_files = ctx.files.len();
        let counter = Arc::new(AtomicUsize::new(0));

        // Generate mutants for all files in parallel
        let all_mutants: Vec<Mutant> = ctx
            .files
            .files()
            .par_iter()
            .filter_map(|path| {
                let result = generator
                    .generate_for_repository_file(ctx.files.root(), path)
                    .ok()?;
                let current = counter.fetch_add(1, Ordering::Relaxed) + 1;
                ctx.report_progress(current, total_files);
                Some(result)
            })
            .flatten()
            .collect();

        let duration = start.elapsed();

        // Build file-level results (all pending)
        let mut file_results: HashMap<PathBuf, FileResult> = HashMap::new();
        for mutant in &all_mutants {
            let entry = file_results
                .entry(mutant.file_path.clone())
                .or_insert_with(|| FileResult {
                    file: mutant.file_path.to_string_lossy().to_string(),
                    mutants: Vec::new(),
                    killed: 0,
                    survived: 0,
                    timeout: 0,
                    error: 0,
                    skipped: 0,
                    score: 0.0,
                });

            entry.mutants.push(MutationResult::new(
                mutant.clone(),
                MutantStatus::Pending,
                0,
            ));
        }

        let mut files: Vec<FileResult> = file_results.into_values().collect();
        files.sort_by(|left, right| left.file.cmp(&right.file));
        let summary = build_summary(&files, duration.as_millis() as u64);

        Ok(Analysis { files, summary })
    }
}

impl AnalyzerTrait for Analyzer {
    type Output = Analysis;

    fn name(&self) -> &'static str {
        "mutation"
    }

    fn description(&self) -> &'static str {
        "Mutation testing to evaluate test suite effectiveness"
    }

    fn analyze(&self, ctx: &AnalysisContext<'_>) -> Result<Self::Output> {
        if !self.allow_dirty {
            let dirty_files: Vec<_> = ctx
                .files
                .iter()
                .map(|file| ctx.files.root().join(file))
                .filter(|file| has_uncommitted_changes(file))
                .collect();
            if !dirty_files.is_empty() {
                return Err(Error::InvalidArgument(format!(
                    "mutation target files have uncommitted changes; commit or stash them, or allow dirty files explicitly: {}",
                    dirty_files
                        .iter()
                        .map(|file| file.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }

        // If dry run, just generate mutants
        if self.dry_run {
            return self.generate_only(ctx);
        }

        install_signal_handler()?;
        // The drop of this value ends the run. Thus each return below, also a
        // return with an error, makes the decision about an interrupt.
        let run = safety::begin_run()?;

        let start = Instant::now();

        // Detect or use provided test command
        let project_root = ctx.files.root();
        let test_cmd = self
            .test_command
            .clone()
            .or_else(|| detect_test_command(project_root))
            .ok_or_else(|| {
                Error::analysis("Could not detect test command. Please provide --test-command")
            })?;

        let generator = self.generator()?;

        let executor_config = ExecutorConfig::with_command(&test_cmd)
            .timeout(self.timeout_secs)
            .working_dir(project_root)
            .jobs(self.effective_jobs())
            .run_id(run.id());
        let executor = AsyncMutantExecutor::new(executor_config);

        let total_files = ctx.files.len();
        let counter = Arc::new(AtomicUsize::new(0));

        let mut file_results: HashMap<PathBuf, FileResult> = HashMap::new();
        let mut sources = HashMap::new();
        let mut mutants_to_execute = Vec::new();

        for path in ctx.files.files() {
            let mutants = match generator.generate_for_repository_file(project_root, path) {
                Ok(m) => m,
                Err(_) => continue,
            };

            if mutants.is_empty() {
                continue;
            }

            // Read the original source
            let source = match fs::read(project_root.join(path)) {
                Ok(s) => s,
                Err(_) => continue,
            };

            let mut file_result = FileResult {
                file: path.to_string_lossy().to_string(),
                mutants: Vec::new(),
                killed: 0,
                survived: 0,
                timeout: 0,
                error: 0,
                skipped: 0,
                score: 0.0,
            };

            // Get source as string for predictor context
            let source_str = String::from_utf8_lossy(&source);
            let lines: Vec<&str> = source_str.lines().collect();

            for mutant in mutants {
                // Check if we should skip this mutant based on ML prediction
                if let (Some(threshold), Some(predictor)) =
                    (self.skip_predicted_threshold, &self.predictor)
                {
                    // Extract context around the mutation (5 lines before and after)
                    let line_idx = mutant.line.saturating_sub(1) as usize;
                    let start = line_idx.saturating_sub(5);
                    let end = (line_idx + 6).min(lines.len());
                    let context = lines[start..end].join("\n");

                    let prediction = predictor.predict(&mutant, &context);
                    if prediction.kill_probability >= threshold {
                        // Skip this mutant - predicted to be killed with high confidence
                        file_result.skipped += 1;
                        file_result.mutants.push(MutationResult::new(
                            mutant,
                            MutantStatus::Skipped,
                            0,
                        ));
                        continue;
                    }
                }

                mutants_to_execute.push(mutant);
            }

            sources.insert(path.clone(), source);
            file_results.insert(path.clone(), file_result);

            let current = counter.fetch_add(1, Ordering::Relaxed) + 1;
            ctx.report_progress(current, total_files);
        }

        let jobs = self.effective_jobs();
        let executed_results = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(jobs)
                        .enable_all()
                        .build()
                        .map_err(|error| {
                            Error::analysis(format!("Failed to create mutation runtime: {error}"))
                        })?;
                    runtime.block_on(executor.execute_mutants(&mutants_to_execute, &sources))
                })
                .join()
        });
        // After an interrupt the executor starts no test command, and the
        // mutants that it did not run look like build errors. This call does
        // not return in that case, thus no report comes from such results.
        run.conclude()?;
        let executed_results = executed_results
            .map_err(|_| Error::analysis("Mutation executor thread panicked"))??;

        for result in executed_results {
            if let Some(file_result) = file_results.get_mut(&result.mutant.file_path) {
                match result.status {
                    MutantStatus::Killed => file_result.killed += 1,
                    MutantStatus::Survived => file_result.survived += 1,
                    MutantStatus::Timeout => file_result.timeout += 1,
                    MutantStatus::BuildError | MutantStatus::Equivalent => file_result.error += 1,
                    MutantStatus::Pending | MutantStatus::Skipped => {}
                }
                file_result.mutants.push(result);
            }
        }

        let mut file_results: Vec<FileResult> = file_results.into_values().collect();
        for file_result in &mut file_results {
            file_result.mutants.sort_by(|left, right| {
                left.mutant
                    .line
                    .cmp(&right.mutant.line)
                    .then_with(|| left.mutant.operator.cmp(&right.mutant.operator))
                    .then_with(|| left.mutant.column.cmp(&right.mutant.column))
                    .then_with(|| left.mutant.id.cmp(&right.mutant.id))
            });
            let total_scored = file_result.killed + file_result.survived;
            if total_scored > 0 {
                file_result.score = file_result.killed as f64 / total_scored as f64;
            }
        }
        file_results.sort_by(|left, right| left.file.cmp(&right.file));

        let duration = start.elapsed();
        let summary = build_summary(&file_results, duration.as_millis() as u64);

        // Check threshold if in check mode
        if let Some(min_score) = self.min_score {
            if summary.mutation_score < min_score {
                return Err(Error::threshold_violation(
                    format!(
                        "Mutation score {:.1}% is below minimum {:.1}%",
                        summary.mutation_score * 100.0,
                        min_score * 100.0
                    ),
                    summary.mutation_score,
                ));
            }
        }

        Ok(Analysis {
            files: file_results,
            summary,
        })
    }

    fn configure(&mut self, _config: &Config) -> Result<()> {
        // Could read from config file in the future
        Ok(())
    }
}

/// Mutation testing analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Analysis {
    /// Per-file results.
    pub files: Vec<FileResult>,
    /// Summary statistics.
    pub summary: Summary,
}

/// Per-file mutation testing result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileResult {
    /// File path.
    pub file: String,
    /// Individual mutant results.
    pub mutants: Vec<MutationResult>,
    /// Number of killed mutants.
    pub killed: usize,
    /// Number of survived mutants.
    pub survived: usize,
    /// Number of timed-out mutants.
    pub timeout: usize,
    /// Number of error mutants.
    pub error: usize,
    /// Number of skipped mutants (ML predicted to be killed).
    #[serde(default)]
    pub skipped: usize,
    /// Mutation score for this file.
    pub score: f64,
}

/// Summary statistics for mutation testing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Summary {
    /// Total files analyzed.
    pub total_files: usize,
    /// Total mutants generated.
    pub total_mutants: usize,
    /// Total killed mutants.
    pub killed: usize,
    /// Total survived mutants.
    pub survived: usize,
    /// Total timed-out mutants.
    pub timeout: usize,
    /// Total error mutants.
    pub error: usize,
    /// Total skipped mutants (ML predicted to be killed).
    #[serde(default)]
    pub skipped: usize,
    /// Overall mutation score (killed / (killed + survived)).
    pub mutation_score: f64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Mutants by operator.
    pub by_operator: HashMap<String, OperatorStats>,
}

/// Statistics for a single operator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatorStats {
    /// Total mutants from this operator.
    pub total: usize,
    /// Killed mutants.
    pub killed: usize,
    /// Survived mutants.
    pub survived: usize,
}

/// Build summary from file results.
fn build_summary(files: &[FileResult], duration_ms: u64) -> Summary {
    let mut summary = Summary {
        total_files: files.len(),
        total_mutants: 0,
        killed: 0,
        survived: 0,
        timeout: 0,
        error: 0,
        skipped: 0,
        mutation_score: 0.0,
        duration_ms,
        by_operator: HashMap::new(),
    };

    for file in files {
        summary.total_mutants += file.mutants.len();
        summary.killed += file.killed;
        summary.skipped += file.skipped;
        summary.survived += file.survived;
        summary.timeout += file.timeout;
        summary.error += file.error;

        // Aggregate by operator
        for result in &file.mutants {
            let op = &result.mutant.operator;
            let entry = summary
                .by_operator
                .entry(op.clone())
                .or_insert(OperatorStats {
                    total: 0,
                    killed: 0,
                    survived: 0,
                });
            entry.total += 1;
            if result.status == MutantStatus::Killed {
                entry.killed += 1;
            } else if result.status == MutantStatus::Survived {
                entry.survived += 1;
            }
        }
    }

    let total_scored = summary.killed + summary.survived;
    if total_scored > 0 {
        summary.mutation_score = summary.killed as f64 / total_scored as f64;
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::FileSet;

    #[test]
    fn test_analyzer_new() {
        let analyzer = Analyzer::new();
        assert_eq!(analyzer.name(), "mutation");
        assert!(!analyzer.dry_run);
    }

    #[test]
    fn test_analyzer_builder() {
        let analyzer = Analyzer::new()
            .operators(vec!["CRR".to_string()])
            .test_command(Some("cargo test".to_string()))
            .timeout(60)
            .dry_run(true)
            .min_score(Some(0.8));

        assert_eq!(analyzer.operators, vec!["CRR"]);
        assert_eq!(analyzer.test_command, Some("cargo test".to_string()));
        assert_eq!(analyzer.timeout_secs, 60);
        assert!(analyzer.dry_run);
        assert_eq!(analyzer.min_score, Some(0.8));
    }

    #[test]
    fn test_build_summary() {
        let files = vec![FileResult {
            file: "a.rs".to_string(),
            mutants: vec![
                MutationResult::new(
                    Mutant::new("1", "a.rs", "CRR", 1, 1, "1", "0", "desc", (0, 1)),
                    MutantStatus::Killed,
                    100,
                ),
                MutationResult::new(
                    Mutant::new("2", "a.rs", "CRR", 2, 1, "2", "0", "desc", (10, 11)),
                    MutantStatus::Survived,
                    100,
                ),
            ],
            killed: 1,
            survived: 1,
            timeout: 0,
            error: 0,
            skipped: 0,
            score: 0.5,
        }];

        let summary = build_summary(&files, 1000);

        assert_eq!(summary.total_files, 1);
        assert_eq!(summary.total_mutants, 2);
        assert_eq!(summary.killed, 1);
        assert_eq!(summary.survived, 1);
        assert!((summary.mutation_score - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_build_summary_empty() {
        let summary = build_summary(&[], 0);

        assert_eq!(summary.total_files, 0);
        assert_eq!(summary.total_mutants, 0);
        assert_eq!(summary.mutation_score, 0.0);
    }

    #[test]
    fn test_build_summary_all_killed() {
        let files = vec![FileResult {
            file: "a.rs".to_string(),
            mutants: vec![MutationResult::new(
                Mutant::new("1", "a.rs", "CRR", 1, 1, "1", "0", "desc", (0, 1)),
                MutantStatus::Killed,
                100,
            )],
            killed: 1,
            survived: 0,
            timeout: 0,
            error: 0,
            skipped: 0,
            score: 1.0,
        }];

        let summary = build_summary(&files, 100);
        assert!((summary.mutation_score - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_summary_by_operator() {
        let files = vec![FileResult {
            file: "a.rs".to_string(),
            mutants: vec![
                MutationResult::new(
                    Mutant::new("1", "a.rs", "CRR", 1, 1, "1", "0", "desc", (0, 1)),
                    MutantStatus::Killed,
                    100,
                ),
                MutationResult::new(
                    Mutant::new("2", "a.rs", "ROR", 2, 1, "<", ">", "desc", (10, 11)),
                    MutantStatus::Survived,
                    100,
                ),
            ],
            killed: 1,
            survived: 1,
            timeout: 0,
            error: 0,
            skipped: 0,
            score: 0.5,
        }];

        let summary = build_summary(&files, 100);

        assert_eq!(summary.by_operator.len(), 2);
        assert_eq!(summary.by_operator["CRR"].killed, 1);
        assert_eq!(summary.by_operator["ROR"].survived, 1);
    }

    #[test]
    fn test_analyzer_new_options() {
        let analyzer = Analyzer::new()
            .jobs(4)
            .coverage_path(Some(PathBuf::from("coverage.json")))
            .incremental(true)
            .skip_equivalent(true)
            .mode(MutationMode::Fast)
            .output_survivors(Some(PathBuf::from("survivors.json")));

        assert_eq!(analyzer.jobs, 4);
        assert_eq!(analyzer.coverage_path, Some(PathBuf::from("coverage.json")));
        assert!(analyzer.incremental);
        assert!(analyzer.skip_equivalent);
        assert_eq!(analyzer.mode, MutationMode::Fast);
        assert_eq!(
            analyzer.output_survivors,
            Some(PathBuf::from("survivors.json"))
        );
    }

    #[test]
    fn test_analyzer_refuses_dirty_files_unless_allowed() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("test.rs");
        std::fs::write(&file, "fn value() -> i32 { 1 }\n").unwrap();
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["add", "."],
            vec!["commit", "-m", "initial"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .unwrap()
                .status
                .success());
        }
        std::fs::write(&file, "fn value() -> i32 { 2 }\n").unwrap();
        let files = FileSet::from_path_default(temp.path()).unwrap();
        let config = crate::config::Config::default();
        let ctx = AnalysisContext::new(&files, &config, Some(temp.path()));

        assert!(Analyzer::new().dry_run(true).analyze(&ctx).is_err());
        assert!(Analyzer::new()
            .dry_run(true)
            .allow_dirty(true)
            .analyze(&ctx)
            .is_ok());
    }

    /// A run that stops with an error before its first mutant must end: the
    /// interrupt watcher must not stay active for a run that does not exist.
    #[cfg(unix)]
    #[test]
    fn test_run_that_stops_with_an_error_ends_the_run() {
        let _serial = safety::PROCESS_GATE_TESTS.lock();
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("test.rs"), "fn value() -> i32 { 1 }\n").unwrap();
        let files = FileSet::from_path_default(temp.path()).unwrap();
        let config = crate::config::Config::default();
        let ctx = AnalysisContext::new(&files, &config, Some(temp.path()));

        // The directory has no project file, thus omen finds no test command.
        let result = Analyzer::new().allow_dirty(true).analyze(&ctx);

        assert!(result.is_err());
        assert_eq!(safety::active_runs_of_the_process(), 0);
        assert_eq!(safety::sigint_disposition(), libc::SIG_DFL);
    }

    #[test]
    fn test_dirty_check_reads_the_file_that_the_run_mutates() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("test.rs");
        std::fs::write(&file, "fn value() -> i32 { 1 }\n").unwrap();
        for args in [
            vec!["init"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["add", "."],
            vec!["commit", "-m", "initial"],
        ] {
            assert!(std::process::Command::new("git")
                .args(args)
                .current_dir(temp.path())
                .output()
                .unwrap()
                .status
                .success());
        }
        std::fs::write(&file, "fn value() -> i32 { 2 }\n").unwrap();
        let files = FileSet::from_path_default(temp.path()).unwrap();
        let config = crate::config::Config::default();
        // The context root is a different directory. The run mutates the
        // files of the file set, so the check must read them there.
        let other = tempfile::tempdir().unwrap();
        let ctx = AnalysisContext::new(&files, &config, Some(other.path()));

        assert!(Analyzer::new().dry_run(true).analyze(&ctx).is_err());
    }

    #[test]
    fn test_mutation_mode_default() {
        let mode = MutationMode::default();
        assert_eq!(mode, MutationMode::All);
    }

    #[test]
    fn test_get_registry_by_mode() {
        let analyzer = Analyzer::new().mode(MutationMode::All);
        let registry = analyzer.get_registry();
        assert_eq!(registry.operators().len(), 3);

        let analyzer = Analyzer::new().mode(MutationMode::Fast);
        let registry = analyzer.get_registry();
        assert_eq!(registry.operators().len(), 2);

        let analyzer = Analyzer::new().mode(MutationMode::Thorough);
        let registry = analyzer.get_registry();
        assert!(registry.operators().len() >= 3);
    }

    /// The names of the operators that give a mutant in a dry run.
    fn operators_of_dry_run(source: &str, analyzer: Analyzer) -> Result<Vec<String>> {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("m.go"), source).unwrap();
        let files = FileSet::from_path_default(temp.path()).unwrap();
        let config = crate::config::Config::default();
        let ctx = AnalysisContext::new(&files, &config, Some(temp.path()));
        let report = analyzer.dry_run(true).allow_dirty(true).analyze(&ctx)?;
        let mut names: Vec<String> = report.summary.by_operator.into_keys().collect();
        names.sort();
        Ok(names)
    }

    const GO_SOURCE: &str = "package demo\n\nfunc Allowed(admin, active bool) bool {\n\tif !active {\n\t\treturn false\n\t}\n\treturn admin && active\n}\n\nfunc Add(a, b int) int {\n\ttotal := a - 7\n\ttotal += b\n\treturn total\n}\n";

    #[test]
    fn test_the_named_operators_give_the_mutants() {
        for name in ["COR", "UOR", "SDL", "RVR", "ASR", "AOR", "CRR"] {
            let analyzer = Analyzer::new().operators(vec![name.to_string()]);
            let found = operators_of_dry_run(GO_SOURCE, analyzer).unwrap();
            assert_eq!(found, [name]);
        }
    }

    #[test]
    fn test_the_mode_selects_the_operators_without_names() {
        let of_mode = |mode| operators_of_dry_run(GO_SOURCE, Analyzer::new().mode(mode)).unwrap();

        assert_eq!(of_mode(MutationMode::All), ["AOR", "CRR"]);
        assert_eq!(of_mode(MutationMode::Fast), ["AOR"]);
        assert_eq!(
            of_mode(MutationMode::Thorough),
            ["AOR", "ASR", "COR", "CRR", "RVR", "SDL", "UOR"]
        );
    }

    #[test]
    fn test_an_unknown_operator_is_an_error() {
        let analyzer = Analyzer::new().operators(vec!["CRR".to_string(), "BOGUS".to_string()]);

        let error = operators_of_dry_run(GO_SOURCE, analyzer)
            .unwrap_err()
            .to_string();

        assert!(error.contains("`BOGUS`"), "{error}");
    }

    #[test]
    fn test_effective_jobs() {
        let analyzer = Analyzer::new().jobs(4);
        assert_eq!(analyzer.effective_jobs(), 4);

        let analyzer = Analyzer::new().jobs(0);
        assert!(analyzer.effective_jobs() > 0); // Should be num_cpus
    }
}
