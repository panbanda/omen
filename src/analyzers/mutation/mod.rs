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
//! **Mutation Score** = Killed / (Killed + Survived). A timeout, a build error,
//! and a mutant that did not run have no effect on the score.
//!
//! A higher mutation score indicates more effective tests.
//!
//! # Safety
//!
//! A run does not write to the checkout. Each worker has a copy of the checkout
//! and changes one file of its copy at a time. An RAII guard restores the file
//! before the next mutant.

pub mod ci;
pub mod coverage;
pub mod equivalent;
mod executor;
mod generator;
pub mod ml_predictor;
mod mutant;
mod operator;
pub mod operators;
mod python_imports;
mod safety;
pub mod worker;
mod workspace;

pub use executor::{
    detect_build_command, detect_test_command, AsyncMutantExecutor, ExecutionResult,
    ExecutorConfig, MutantExecutor, ProgressCallback,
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

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::core::{AnalysisContext, Analyzer as AnalyzerTrait, Error, FileSet, Result, SourceFile};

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
    /// Command that compiles the code before the tests of each mutant.
    build_command: Option<String>,
    /// Timeout in seconds.
    timeout_secs: u64,
    /// Whether to only generate mutants (no execution).
    dry_run: bool,
    /// Minimum mutation score threshold for check mode.
    min_score: Option<f64>,
    /// Number of parallel workers (0 = auto-detect). Each worker has its own
    /// copy of the checkout.
    jobs: usize,
    /// Path to coverage JSON for filtering.
    coverage_path: Option<PathBuf>,
    /// Incremental mode (only changed files).
    incremental: bool,
    /// The reference that the incremental mode compares with. Without it, the
    /// reference is the default branch.
    base_ref: Option<String>,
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
            build_command: None,
            timeout_secs: 30,
            dry_run: false,
            min_score: None,
            jobs: 1,
            coverage_path: None,
            incremental: false,
            base_ref: None,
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

    /// Set the build command. If it fails for a mutant, the mutant is a build
    /// error and has no effect on the score.
    pub fn build_command(mut self, cmd: Option<String>) -> Self {
        self.build_command = cmd;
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

    /// Set the reference that the incremental mode compares with.
    pub fn base_ref(mut self, base_ref: Option<String>) -> Self {
        self.base_ref = base_ref;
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

    /// The commands of the run: the build command, if there is one, and the
    /// test command.
    fn commands(&self, project_root: &Path) -> Result<(Option<String>, String)> {
        let detected_build = detect_build_command(project_root);
        let build_command = match (&self.build_command, &self.test_command) {
            (Some(command), _) => Some(command.clone()),
            (None, None) => detected_build,
            (None, Some(_)) => {
                if let Some(command) = detected_build {
                    eprintln!(
                        "Warning: Without --build-command, a mutant that does not compile counts as killed. For this project, the command can be '{command}'."
                    );
                }
                None
            }
        };
        let test_command = self
            .test_command
            .clone()
            .or_else(|| detect_test_command(project_root))
            .ok_or_else(|| {
                Error::analysis("Could not detect test command. Please provide --test-command")
            })?;
        Ok((build_command, test_command))
    }

    /// Generate the mutants of all files and apply the filters. A dry run and
    /// a run with tests use the same mutants.
    fn plan(&self, ctx: &AnalysisContext<'_>) -> Result<Plan> {
        let generator = self.generator()?;
        let root = ctx.files.root();
        let coverage = match &self.coverage_path {
            Some(path) => {
                Some(coverage::parse_auto(path)?.for_repository(root, &go_modules(ctx.files))?)
            }
            None => None,
        };

        let total_files = ctx.files.len();
        let counter = AtomicUsize::new(0);
        let index = test_code_index(ctx)?;
        let index: HashMap<&str, _> = index
            .files
            .iter()
            .map(|file| (file.file.as_str(), file))
            .collect();

        let generated: Vec<(PathBuf, SourceFile, Vec<Mutant>)> = ctx
            .files
            .files()
            .par_iter()
            .filter_map(|path| {
                let file = SourceFile::load(root.join(path)).ok()?;
                let mut mutants = generator
                    .generate_for_content(&file.content, file.language, path)
                    .ok()?;
                // A changed value in a test fails the test, thus such a mutant
                // tells nothing about the quality of the tests.
                if let Some(symbols) = index.get(path.to_string_lossy().as_ref()) {
                    if symbols.syntax_error {
                        ctx.note_syntax_error(path);
                    }
                    mutants.retain(|mutant| !symbols.is_test_at(mutant.byte_range.0));
                }
                let current = counter.fetch_add(1, Ordering::Relaxed) + 1;
                ctx.report_progress(current, total_files);
                Some((path.clone(), file, mutants))
            })
            .collect();

        let mut plan = Plan::default();
        let mut files = HashMap::new();
        let mut mutants = Vec::new();
        for (path, file, file_mutants) in generated {
            files.insert(path, file);
            mutants.extend(file_mutants);
        }

        if self.incremental {
            let base_ref = match &self.base_ref {
                Some(base_ref) => base_ref.clone(),
                None => super::changes::detect_default_branch(root)?,
            };
            let total = mutants.len();
            mutants = ci::IncrementalMutation::new(&base_ref).filter_to_changes(mutants, root)?;
            plan.unchanged = total - mutants.len();
        }
        if let Some(coverage) = coverage {
            let (covered, uncovered) = coverage.filter_covered(mutants);
            mutants = covered;
            plan.uncovered = uncovered.len();
        }

        let mut by_file: HashMap<PathBuf, Vec<Mutant>> = HashMap::new();
        for mutant in mutants {
            by_file
                .entry(mutant.file_path.clone())
                .or_default()
                .push(mutant);
        }
        plan.files = by_file
            .into_iter()
            .collect::<Vec<_>>()
            .into_par_iter()
            .filter_map(|(path, mutants)| {
                let file = files.get(&path)?;
                Some(self.plan_file(path, file, mutants))
            })
            .collect();
        plan.files
            .sort_by(|left, right| left.result.file.cmp(&right.result.file));
        Ok(plan)
    }

    /// Give the mutants that the run must not test their final status.
    fn plan_file(&self, path: PathBuf, file: &SourceFile, mutants: Vec<Mutant>) -> FilePlan {
        let mut result = FileResult {
            file: path.to_string_lossy().to_string(),
            ..FileResult::default()
        };

        let equivalent: std::collections::HashSet<String> = if self.skip_equivalent {
            crate::parser::Parser::new()
                .parse(&file.content, file.language, &path)
                .map(|parsed| {
                    equivalent::EquivalenceScorer::new()
                        .filter_with_scores(mutants.clone(), &parsed, EQUIVALENCE_THRESHOLD)
                        .filtered
                        .into_iter()
                        .map(|scored| scored.mutant.id)
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Default::default()
        };

        let text = String::from_utf8_lossy(&file.content);
        let lines: Vec<&str> = text.lines().collect();
        let mut to_execute = Vec::new();
        for mutant in mutants {
            if equivalent.contains(&mutant.id) {
                result.equivalent += 1;
                result
                    .mutants
                    .push(MutationResult::new(mutant, MutantStatus::Equivalent, 0));
            } else if self.is_predicted_kill(&mutant, &lines) {
                result.skipped += 1;
                result
                    .mutants
                    .push(MutationResult::new(mutant, MutantStatus::Skipped, 0));
            } else {
                to_execute.push(mutant);
            }
        }
        FilePlan {
            path,
            source: file.content.to_vec(),
            result,
            to_execute,
        }
    }

    /// The trained model predicts, with the necessary probability, that the
    /// tests kill the mutant.
    fn is_predicted_kill(&self, mutant: &Mutant, lines: &[&str]) -> bool {
        let (Some(threshold), Some(predictor)) = (self.skip_predicted_threshold, &self.predictor)
        else {
            return false;
        };
        // The context is five lines before and after the mutation.
        let line = (mutant.line.saturating_sub(1) as usize).min(lines.len());
        let context = lines[line.saturating_sub(5)..(line + 6).min(lines.len())].join("\n");
        predictor.predict(mutant, &context).kill_probability >= threshold
    }

    /// Generate mutants for all files without executing tests.
    pub fn generate_only(&self, ctx: &AnalysisContext<'_>) -> Result<Analysis> {
        let start = Instant::now();
        let mut plan = self.plan(ctx)?;
        for file in &mut plan.files {
            let pending = std::mem::take(&mut file.to_execute);
            file.result.mutants.extend(
                pending
                    .into_iter()
                    .map(|mutant| MutationResult::new(mutant, MutantStatus::Pending, 0)),
            );
        }
        Ok(plan.into_analysis(start))
    }

    /// Test each mutant of the plan. Each worker has a copy of the checkout,
    /// and the tests must pass in each copy before the first mutant.
    fn execute(
        &self,
        plan: &Plan,
        project_root: &Path,
        mut config: ExecutorConfig,
    ) -> Result<Executed> {
        let mutants: Vec<Mutant> = plan
            .files
            .iter()
            .flat_map(|file| file.to_execute.iter().cloned())
            .collect();
        if mutants.is_empty() {
            return Ok(Executed::default());
        }
        config.python_imports = python_imports::PythonImports::new(
            project_root,
            plan.files
                .iter()
                .filter(|file| !file.to_execute.is_empty())
                .map(|file| &file.path),
        )?
        .map(Arc::new);
        let sources = plan
            .files
            .iter()
            .map(|file| (file.path.clone(), file.source.clone()))
            .collect();

        let jobs = self.effective_jobs().min(mutants.len());
        let workspaces = (0..jobs)
            .map(|_| workspace::Workspace::copy_of(project_root))
            .collect::<Result<Vec<_>>>()?;
        let trees = workspaces
            .iter()
            .map(|workspace| workspace.root().to_path_buf())
            .collect();
        let executor = AsyncMutantExecutor::new(config.jobs(jobs).working_dirs(trees));

        // The caller can be in an async runtime, for example in the server.
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(jobs)
                        .enable_all()
                        .build()
                        .map_err(|error| {
                            Error::analysis(format!("Failed to create mutation runtime: {error}"))
                        })?;
                    runtime.block_on(async {
                        let executor = executor.check_clean_code().await?;
                        Ok(Executed {
                            results: executor.execute_mutants(&mutants, &sources).await?,
                            not_imported: executor.not_imported().clone(),
                        })
                    })
                })
                .join()
        })
        .map_err(|_| Error::analysis("Mutation executor thread panicked"))?
    }
}

/// The results of the mutants that ran.
#[derive(Default)]
struct Executed {
    results: Vec<MutationResult>,
    /// The Python files that the tests did not import from the copy, as far as
    /// Python told.
    not_imported: BTreeSet<PathBuf>,
}

/// The equivalence score at which `--skip-equivalent` removes a mutant. Only a
/// mutant in a log call or in code that does not run has this score.
const EQUIVALENCE_THRESHOLD: f64 = 0.95;

/// The mutants of a run after the filters.
#[derive(Default)]
struct Plan {
    files: Vec<FilePlan>,
    /// The number of mutants in files that did not change.
    unchanged: usize,
    /// The number of mutants on lines that no test runs.
    uncovered: usize,
}

struct FilePlan {
    path: PathBuf,
    source: Vec<u8>,
    /// The mutants that have a final status.
    result: FileResult,
    to_execute: Vec<Mutant>,
}

impl Plan {
    fn into_analysis(self, start: Instant) -> Analysis {
        let files: Vec<FileResult> = self
            .files
            .into_iter()
            .map(|file| file.result)
            .filter(|file| !file.mutants.is_empty())
            .collect();
        let mut summary = build_summary(&files, start.elapsed().as_millis() as u64);
        summary.unchanged = self.unchanged;
        summary.uncovered = self.uncovered;
        Analysis { files, summary }
    }
}

/// The index that tells which code is test code. A `#[cfg(test)]` declaration
/// can be in a different file than its module, thus the index has each file of
/// the repository, not only the target files.
fn test_code_index(ctx: &AnalysisContext<'_>) -> Result<Arc<crate::index::build::CodeIndex>> {
    let root = ctx.files.root().to_path_buf();
    let mut files = FileSet::from_path(&root, ctx.config)?.files().to_vec();
    files.extend(ctx.files.files().iter().cloned());
    files.sort();
    files.dedup();
    let files = FileSet::from_files(root, files);
    let context = AnalysisContext::new(&files, ctx.config, None);
    context.code_index()
}

/// The name and the directory of each Go module that has a file of the set.
fn go_modules(files: &FileSet) -> Vec<(String, PathBuf)> {
    let directories: BTreeSet<&Path> = files
        .files()
        .iter()
        .filter(|file| file.extension().is_some_and(|extension| extension == "go"))
        .flat_map(|file| file.ancestors().skip(1))
        .collect();
    directories
        .into_iter()
        .filter_map(|directory| {
            let manifest = files.root().join(directory).join("go.mod");
            let text = std::fs::read_to_string(manifest).ok()?;
            let name = text.lines().find_map(|line| {
                let name = line.trim().strip_prefix("module ")?;
                Some(
                    name.split("//")
                        .next()?
                        .trim()
                        .trim_matches('"')
                        .to_string(),
                )
            })?;
            Some((name, directory.to_path_buf()))
        })
        .collect()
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
        let project_root = ctx.files.root();
        let (build_command, test_command) = self.commands(project_root)?;
        let config = ExecutorConfig::with_command(&test_command)
            .build_command(build_command)
            .timeout(self.timeout_secs)
            .run_id(run.id());

        let mut plan = self.plan(ctx)?;
        let executed = self.execute(&plan, project_root, config);
        // After an interrupt the executor starts no test command, and the
        // mutants that it did not run look like build errors. This call does
        // not return in that case, thus no report comes from such results.
        run.conclude()?;

        let mut positions: HashMap<PathBuf, usize> = HashMap::new();
        for (position, file) in plan.files.iter().enumerate() {
            positions.insert(file.path.clone(), position);
        }
        let executed = executed?;
        for result in executed.results {
            let Some(&position) = positions.get(&result.mutant.file_path) else {
                continue;
            };
            let file_result = &mut plan.files[position].result;
            match result.status {
                MutantStatus::Killed => file_result.killed += 1,
                MutantStatus::Survived => file_result.survived += 1,
                MutantStatus::Timeout => file_result.timeout += 1,
                MutantStatus::BuildError => file_result.error += 1,
                MutantStatus::Equivalent | MutantStatus::Pending | MutantStatus::Skipped => {}
            }
            file_result.mutants.push(result);
        }
        for file in &mut plan.files {
            let file_result = &mut file.result;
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
        let analysis = plan.into_analysis(start);
        let summary = &analysis.summary;
        let not_imported: BTreeSet<PathBuf> = analysis
            .files
            .iter()
            .filter(|file| file.killed == 0 && file.survived > 0)
            .map(|file| PathBuf::from(&file.file))
            .filter(|file| executed.not_imported.contains(file))
            .collect();
        if !not_imported.is_empty() {
            eprintln!(
                "Warning: Omen did not see that the tests import {}, and the tests killed no mutant there. The files have no test, or the tests read the code from a different place than the copy of the checkout, for example from an installed package.",
                python_imports::list(not_imported.iter())
            );
        } else if summary.killed == 0 && summary.survived > 0 {
            eprintln!(
                "Warning: The tests killed no mutant. The mutants are in a copy of the checkout below {}. The tests must not read the code from an absolute path.",
                std::env::temp_dir().display()
            );
        }

        // Check threshold if in check mode
        if let Some(min_score) = self
            .min_score
            .filter(|_| summary.reason_without_result().is_none())
        {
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

        Ok(analysis)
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
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    /// Number of mutants that `--skip-equivalent` did not test.
    #[serde(default)]
    pub equivalent: usize,
    /// Mutation score for this file.
    pub score: f64,
}

/// Summary statistics for mutation testing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    /// Total mutants that `--skip-equivalent` did not test. The value is an
    /// estimate: a test can kill such a mutant.
    #[serde(default)]
    pub equivalent: usize,
    /// The mutants that `--incremental` removed. `total_mutants` does not have them.
    #[serde(default)]
    pub unchanged: usize,
    /// The mutants that `--coverage` removed. `total_mutants` does not have them.
    #[serde(default)]
    pub uncovered: usize,
    /// Overall mutation score (killed / (killed + survived)).
    pub mutation_score: f64,
    /// Duration in milliseconds.
    pub duration_ms: u64,
    /// Mutants by operator.
    pub by_operator: HashMap<String, OperatorStats>,
}

impl Summary {
    /// The reason why the options of the run left no mutant to test. The score
    /// then has no meaning, and a gate must not read it. A run in which each
    /// mutant is a build error or a timeout, or has no coverage, gives no reason.
    pub fn reason_without_result(&self) -> Option<String> {
        if self.total_mutants == 0
            || self.uncovered > 0
            || self.skipped + self.equivalent != self.total_mutants
        {
            return None;
        }
        Some(format!(
            "no mutant ran, because --skip-predicted removed {} of {} mutants and --skip-equivalent removed {}",
            self.skipped, self.total_mutants, self.equivalent
        ))
    }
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
        duration_ms,
        ..Summary::default()
    };

    for file in files {
        summary.total_mutants += file.mutants.len();
        summary.killed += file.killed;
        summary.skipped += file.skipped;
        summary.equivalent += file.equivalent;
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
            equivalent: 0,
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
            equivalent: 0,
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
            equivalent: 0,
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
