//! Test executor for mutation testing.
//!
//! Runs test commands against mutated code and determines if mutants
//! are killed or survived. Supports both synchronous and async execution
//! with parallel worker pools.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::process::Command as AsyncCommand;
use tokio::time::timeout;

use crate::core::{Error, Result};

use super::mutant::{MutantStatus, MutationResult};
use super::python_imports::{list, python_path, PythonImports};
use super::safety::MutationGuard;
use super::worker::{FileLockManager, ProgressUpdate, WorkItem, WorkQueue};
use super::Mutant;

fn build_work_items(mutants: &[Mutant], sources: &HashMap<PathBuf, Vec<u8>>) -> Vec<WorkItem> {
    let shared_sources: HashMap<&PathBuf, Arc<Vec<u8>>> = sources
        .iter()
        .map(|(path, source)| (path, Arc::new(source.clone())))
        .collect();
    let mut file_positions = HashMap::new();
    let mut mutants_by_file: Vec<Vec<&Mutant>> = Vec::new();
    for mutant in mutants {
        let position = if let Some(&position) = file_positions.get(&mutant.file_path) {
            position
        } else {
            let position = mutants_by_file.len();
            file_positions.insert(&mutant.file_path, position);
            mutants_by_file.push(Vec::new());
            position
        };
        mutants_by_file[position].push(mutant);
    }

    let mut work_items = Vec::with_capacity(mutants.len());
    let max_mutants = mutants_by_file.iter().map(Vec::len).max().unwrap_or(0);
    for index in 0..max_mutants {
        for file_mutants in &mutants_by_file {
            let Some(mutant) = file_mutants.get(index) else {
                continue;
            };
            if let Some(source) = shared_sources.get(&mutant.file_path) {
                work_items.push(WorkItem::new((*mutant).clone(), Arc::clone(source)));
            }
        }
    }
    work_items
}

/// Progress callback type for async execution.
pub type ProgressCallback = Box<dyn Fn(ProgressUpdate) + Send + Sync>;

/// Configuration for test execution.
#[derive(Clone)]
pub struct ExecutorConfig {
    /// Test command to run.
    pub test_command: String,
    /// Command that compiles the code before the test command. If it fails for
    /// a mutant, the mutant is a build error.
    pub build_command: Option<String>,
    /// Timeout in seconds for each test run.
    pub timeout_secs: u64,
    /// The longest time for a build command. Without a value there is no limit.
    build_timeout: Option<Duration>,
    /// Working directory for test execution.
    pub working_dir: Option<std::path::PathBuf>,
    /// The working directories of the parallel workers, one for each worker.
    /// Without a value, one worker uses `working_dir`: two mutants must not be
    /// in one directory at the same time.
    pub working_dirs: Vec<PathBuf>,
    /// Whether to capture test output.
    pub capture_output: bool,
    /// Number of parallel workers (0 = num_cpus).
    pub jobs: usize,
    /// The trace of the files that the tests of a Python project import.
    pub(super) python_imports: Option<Arc<PythonImports>>,
    /// The directories that are first in `PYTHONPATH`, relative to the working
    /// directory.
    python_path: Vec<PathBuf>,
    /// The mutation run that owns the guards. A failed restore is reported to this run.
    pub run_id: u64,
    /// Progress callback (optional).
    progress_callback: Option<Arc<ProgressCallback>>,
}

impl std::fmt::Debug for ExecutorConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutorConfig")
            .field("test_command", &self.test_command)
            .field("build_command", &self.build_command)
            .field("timeout_secs", &self.timeout_secs)
            .field("working_dir", &self.working_dir)
            .field("working_dirs", &self.working_dirs)
            .field("capture_output", &self.capture_output)
            .field("jobs", &self.jobs)
            .field("progress_callback", &self.progress_callback.is_some())
            .finish()
    }
}

impl Default for ExecutorConfig {
    fn default() -> Self {
        Self {
            test_command: "cargo test".to_string(),
            build_command: None,
            timeout_secs: 30,
            build_timeout: None,
            working_dir: None,
            working_dirs: Vec::new(),
            capture_output: false,
            jobs: 0,
            python_imports: None,
            python_path: Vec::new(),
            run_id: 0,
            progress_callback: None,
        }
    }
}

impl ExecutorConfig {
    /// Create a new executor config with the given test command.
    pub fn with_command(command: impl Into<String>) -> Self {
        Self {
            test_command: command.into(),
            ..Default::default()
        }
    }

    /// Set the run that owns the guards of the executor.
    pub fn run_id(mut self, run_id: u64) -> Self {
        self.run_id = run_id;
        self
    }

    /// Set the timeout.
    pub fn timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = secs;
        self
    }

    /// The file that a mutant changes. A relative mutant path is relative to
    /// the working directory of the test command, which is the repository root.
    pub fn mutant_file(&self, mutant: &Mutant) -> std::path::PathBuf {
        match &self.working_dir {
            Some(root) => root.join(&mutant.file_path),
            None => mutant.file_path.clone(),
        }
    }

    /// Set the working directory.
    pub fn working_dir(mut self, dir: impl Into<std::path::PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    /// Set the working directory of each parallel worker.
    pub fn working_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.working_dirs = dirs;
        self
    }

    /// Set the build command.
    pub fn build_command(mut self, command: Option<String>) -> Self {
        self.build_command = command;
        self
    }

    /// The configuration of each worker. The number of workers is the number
    /// of jobs, but not more than the number of working directories.
    fn workers(&self) -> Vec<Self> {
        if self.working_dirs.is_empty() {
            return vec![self.clone()];
        }
        self.working_dirs
            .iter()
            .take(self.effective_jobs())
            .map(|dir| self.clone().working_dir(dir))
            .collect()
    }

    /// Enable output capture.
    pub fn capture_output(mut self, capture: bool) -> Self {
        self.capture_output = capture;
        self
    }

    /// Set the number of parallel jobs.
    pub fn jobs(mut self, jobs: usize) -> Self {
        self.jobs = jobs;
        self
    }

    /// Set the progress callback.
    pub fn progress_callback<F>(mut self, callback: F) -> Self
    where
        F: Fn(ProgressUpdate) + Send + Sync + 'static,
    {
        self.progress_callback = Some(Arc::new(Box::new(callback)));
        self
    }

    /// Get the effective number of jobs.
    pub fn effective_jobs(&self) -> usize {
        if self.jobs == 0 {
            std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1)
        } else {
            self.jobs
        }
    }
}

/// Executor for running tests against mutants.
pub struct MutantExecutor {
    config: ExecutorConfig,
}

impl MutantExecutor {
    /// Create a new executor with the given configuration.
    pub fn new(config: ExecutorConfig) -> Self {
        Self { config }
    }

    /// Execute tests against a single mutant.
    ///
    /// This applies the mutation, runs tests, and restores the original file.
    pub fn execute_mutant(&self, mutant: &Mutant, source: &[u8]) -> Result<MutationResult> {
        let start = Instant::now();

        // Create guard to ensure file is restored
        let mut guard =
            MutationGuard::new_for_run(self.config.mutant_file(mutant), self.config.run_id)?;

        // Apply the mutation
        let mutated_content = mutant.apply(source);
        guard.apply(&mutated_content)?;

        // Run tests
        let status = self.run_tests();
        let duration_ms = start.elapsed().as_millis() as u64;

        // Guard will restore the file when dropped
        drop(guard);

        let result = MutationResult::new(mutant.clone(), status, duration_ms);

        if self.config.capture_output {
            // Output is captured in run_tests if needed
        }

        Ok(result)
    }

    /// Execute tests and return the mutant status.
    fn run_tests(&self) -> MutantStatus {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", &self.config.test_command]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", &self.config.test_command]);
            c
        };

        if let Some(dir) = &self.config.working_dir {
            cmd.current_dir(dir);
        }

        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);

        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());

        let timeout = Duration::from_secs(self.config.timeout_secs);

        match execute_with_timeout(&mut cmd, timeout) {
            ExecutionResult::Success => MutantStatus::Survived,
            ExecutionResult::Failed => MutantStatus::Killed,
            ExecutionResult::Timeout => MutantStatus::Timeout,
            ExecutionResult::Error => MutantStatus::BuildError,
        }
    }

    /// Get the executor configuration.
    pub fn config(&self) -> &ExecutorConfig {
        &self.config
    }
}

/// Result of executing a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionResult {
    /// Command succeeded (exit code 0).
    Success,
    /// Command failed (non-zero exit code).
    Failed,
    /// Command timed out.
    Timeout,
    /// Error executing command.
    Error,
}

/// Async executor for parallel mutation testing.
///
/// This executor runs mutants in parallel using a configurable worker pool.
/// Each worker has its own working directory, and thus tests one mutant at a
/// time.
pub struct AsyncMutantExecutor {
    config: ExecutorConfig,
    /// File lock manager for the callers of `execute_mutant`.
    file_locks: Arc<FileLockManager>,
    /// Shutdown flag for graceful termination.
    shutdown: Arc<AtomicBool>,
    /// The Python files that the tests did not import from the copy.
    not_imported: BTreeSet<PathBuf>,
}

impl AsyncMutantExecutor {
    /// Create a new async executor with the given configuration.
    pub fn new(config: ExecutorConfig) -> Self {
        Self {
            config,
            file_locks: Arc::new(FileLockManager::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            not_imported: BTreeSet::new(),
        }
    }

    /// Run the build command and the test command in each working directory,
    /// without a mutant and without a time limit. If a command fails there, it
    /// also fails for each mutant, and the results have no meaning: an error.
    ///
    /// The run also makes sure that Python tests import the files with a mutant
    /// from the working directory. If they import them from the checkout, the
    /// working directory gets the first place in `PYTHONPATH`. If that has no
    /// effect, the result is an error.
    pub async fn check_clean_code(mut self) -> Result<Self> {
        let (mut longest_build, mut longest_test) = self.clean_runs().await?;
        if let Some(imports) = self.config.python_imports.clone() {
            let copy = self.config.workers()[0].working_dir.clone();
            let copy = copy.unwrap_or_else(|| PathBuf::from("."));
            let mut imported = imports.take(&copy)?;
            if !imported.from_checkout.is_empty() {
                self.config.python_path = imports.search_path(&imported);
                if self.config.python_path.is_empty() {
                    return Err(imports.error(&imported));
                }
                eprintln!(
                    "Note: The tests import {} from the checkout. Omen puts the directories of the copy first in PYTHONPATH.",
                    list(imported.from_checkout.keys())
                );
                (longest_build, longest_test) = self.clean_runs().await?;
                imported = imports.take(&copy)?;
                if !imported.from_checkout.is_empty() {
                    return Err(imports.error(&imported));
                }
            }
            self.not_imported = imports.files_without_import(&imported);
        }

        let limit = Duration::from_secs(self.config.timeout_secs);
        if longest_test >= limit {
            let message = format!(
                "The tests need {:.1} s without a mutant, and the timeout is {} s",
                longest_test.as_secs_f64(),
                self.config.timeout_secs
            );
            // Without a build command, this time can include a build that the
            // tests of a mutant do not need again.
            if self.config.build_command.is_some() {
                return Err(Error::analysis(format!(
                    "{message}. Increase the value of --timeout."
                )));
            }
            eprintln!("Warning: {message}. A mutant can get the status timeout.");
        }
        // The clean run compiles all the code. A mutant cannot need much more.
        self.config.build_timeout = Some(limit.max(longest_build * 2));
        Ok(self)
    }

    /// Run the two commands one time in each working directory. The first one
    /// records the Python imports. The result is the longest time of each command.
    async fn clean_runs(&self) -> Result<(Duration, Duration)> {
        let mut handles = Vec::new();
        for (number, worker) in self.config.workers().into_iter().enumerate() {
            let imports = worker.python_imports.clone().filter(|_| number == 0);
            handles.push(tokio::spawn(async move {
                clean_run(&worker, imports.as_deref()).await
            }));
        }
        let mut longest_build = Duration::ZERO;
        let mut longest_test = Duration::ZERO;
        for handle in handles {
            let (build, test) = handle
                .await
                .map_err(|error| Error::analysis(format!("The clean run stopped: {error}")))??;
            longest_build = longest_build.max(build);
            longest_test = longest_test.max(test);
        }
        Ok((longest_build, longest_test))
    }

    /// The Python files that have a mutant and that the tests did not import
    /// from the copy, as far as Python told. An interpreter that ignores
    /// `PYTHONPATH` gives no information.
    pub(super) fn not_imported(&self) -> &BTreeSet<PathBuf> {
        &self.not_imported
    }

    /// Execute tests against multiple mutants in parallel.
    pub async fn execute_mutants(
        &self,
        mutants: &[Mutant],
        sources: &HashMap<PathBuf, Vec<u8>>,
    ) -> Result<Vec<MutationResult>> {
        if mutants.is_empty() {
            return Ok(vec![]);
        }

        let total = mutants.len();
        let progress = Arc::new(parking_lot::Mutex::new(ProgressUpdate::new(total)));
        let results = Arc::new(parking_lot::Mutex::new(Vec::with_capacity(total)));

        // Create work items
        let work_items = build_work_items(mutants, sources);

        let queue = Arc::new(WorkQueue::new(work_items));

        // Spawn worker tasks
        let mut handles = Vec::new();

        for config in self.config.workers() {
            let shutdown = Arc::clone(&self.shutdown);
            let queue = Arc::clone(&queue);
            let results = Arc::clone(&results);
            let progress = Arc::clone(&progress);

            let handle = tokio::spawn(async move {
                let mut unread = None;
                while !shutdown.load(Ordering::Relaxed) {
                    // Try to steal work
                    let item = match queue.steal() {
                        Some(item) => item,
                        None => break,
                    };

                    // Execute the mutant
                    let result =
                        execute_mutant_async(&item.mutant, &item.source, &config, &mut unread)
                            .await;

                    // Update progress
                    {
                        let mut prog = progress.lock();
                        prog.update(result.status);
                        if let Some(ref callback) = config.progress_callback {
                            callback(prog.clone());
                        }
                    }

                    // Store result
                    results.lock().push(result);

                    // Mark work as complete
                    queue.complete();
                }
            });

            handles.push(handle);
        }

        // Wait for all workers to complete
        for handle in handles {
            handle
                .await
                .map_err(|error| Error::analysis(format!("A mutation worker stopped: {error}")))?;
        }

        let mutex = Arc::try_unwrap(results)
            .unwrap_or_else(|arc| parking_lot::Mutex::new(arc.lock().clone()));
        Ok(mutex.into_inner())
    }

    /// Execute a single mutant asynchronously.
    pub async fn execute_mutant(&self, mutant: &Mutant, source: &[u8]) -> Result<MutationResult> {
        // Acquire file lock
        let file_lock = self.file_locks.get_lock(&mutant.file_path);
        let _file_permit = file_lock
            .acquire()
            .await
            .map_err(|_| crate::core::Error::analysis("Failed to acquire file lock"))?;

        Ok(execute_mutant_async(mutant, source, &self.config, &mut None).await)
    }

    /// Signal graceful shutdown.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
    }

    /// Check if shutdown has been requested.
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    /// Get the executor configuration.
    pub fn config(&self) -> &ExecutorConfig {
        &self.config
    }
}

/// Execute a single mutant asynchronously.
///
/// `unread` is the file that the last mutant of this working directory restored.
/// No command ran after that restore.
async fn execute_mutant_async(
    mutant: &Mutant,
    source: &[u8],
    config: &ExecutorConfig,
    unread: &mut Option<PathBuf>,
) -> MutationResult {
    let start = Instant::now();

    let file = config.mutant_file(mutant);
    if let Some(reason) = super::safety::mutation_refusal(&file) {
        super::safety::report_refusal_once(&file, &reason);
        return MutationResult::new(mutant.clone(), MutantStatus::Skipped, 0);
    }

    // Create guard to ensure file is restored
    let guard = match MutationGuard::new_for_run(config.mutant_file(mutant), config.run_id) {
        Ok(g) => g,
        Err(_) => {
            return MutationResult::new(mutant.clone(), MutantStatus::BuildError, 0);
        }
    };

    // Apply the mutation
    let mutated_content = mutant.apply(source);
    let is_unread = unread.take().is_some_and(|last| last == file);
    let mut guard = guard.after_unread_restore(is_unread);
    if guard.apply(&mutated_content).is_err() {
        return MutationResult::new(mutant.clone(), MutantStatus::BuildError, 0);
    }

    // Run tests asynchronously. A mutant that does not compile tells nothing
    // about the tests.
    let status = if run_build_async(config).await {
        run_tests_async(config).await
    } else {
        MutantStatus::BuildError
    };
    let duration_ms = start.elapsed().as_millis() as u64;

    // Restore original file
    drop(guard);
    *unread = Some(file);

    MutationResult::new(mutant.clone(), status, duration_ms)
}

/// Run the build command and the test command on the code without a mutant.
/// The result is the time of each one. The test command also writes `imports`.
async fn clean_run(
    config: &ExecutorConfig,
    imports: Option<&PythonImports>,
) -> Result<(Duration, Duration)> {
    let mut times = [Duration::ZERO; 2];
    let commands = [
        (config.build_command.as_ref(), None),
        (Some(&config.test_command), imports),
    ];
    for ((command, imports), time) in commands.into_iter().zip(&mut times) {
        let Some(command) = command else { continue };
        let mut output = tempfile::NamedTempFile::new().map_err(Error::Io)?;
        let mut start = Instant::now();
        let trace = imports.map(PythonImports::directory);
        let mut status =
            run_command_async(command, config, None, Some(output.as_file()), trace).await;
        // Without the trace, the command has the environment of a mutant. A test
        // that does not accept the trace must not stop the run.
        if status != ExecutionResult::Success && imports.is_some_and(PythonImports::has_interpreter)
        {
            output = tempfile::NamedTempFile::new().map_err(Error::Io)?;
            start = Instant::now();
            status = run_command_async(command, config, None, Some(output.as_file()), None).await;
        }
        *time = start.elapsed();
        if status != ExecutionResult::Success {
            let text = fs::read(output.path()).unwrap_or_default();
            return Err(Error::analysis(format!(
                "`{command}` fails without a mutant, thus the mutation run did not start. The command runs in a copy of the checkout. The end of its output:\n{}",
                last_lines(&String::from_utf8_lossy(&text))
            )));
        }
    }
    let [build, test] = times;
    Ok((build, test))
}

/// The last 20 lines of a text.
fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}

/// Run the build command, if there is one. The result is `false` if the code
/// does not compile, or if the build does not stop in time.
async fn run_build_async(config: &ExecutorConfig) -> bool {
    let Some(command) = &config.build_command else {
        return true;
    };
    run_command_async(command, config, config.build_timeout, None, None).await
        == ExecutionResult::Success
}

/// Run tests asynchronously with timeout.
async fn run_tests_async(config: &ExecutorConfig) -> MutantStatus {
    let limit = Duration::from_secs(config.timeout_secs);
    match run_command_async(&config.test_command, config, Some(limit), None, None).await {
        ExecutionResult::Success => MutantStatus::Survived,
        ExecutionResult::Failed => MutantStatus::Killed,
        ExecutionResult::Timeout => MutantStatus::Timeout,
        ExecutionResult::Error => MutantStatus::BuildError,
    }
}

/// Run a shell command in the working directory. `output` gets its output, and
/// `trace` is the directory of the module that records the Python imports.
async fn run_command_async(
    command: &str,
    config: &ExecutorConfig,
    limit: Option<Duration>,
    output: Option<&fs::File>,
    trace: Option<&Path>,
) -> ExecutionResult {
    let mut cmd = if cfg!(windows) {
        let mut c = AsyncCommand::new("cmd");
        c.args(["/C", command]);
        c
    } else {
        let mut c = AsyncCommand::new("sh");
        c.args(["-c", command]);
        c
    };

    if let Some(dir) = &config.working_dir {
        cmd.current_dir(dir);
    }

    match python_path(trace, &config.python_path, config.working_dir.as_deref()) {
        Ok(Some(value)) => {
            cmd.env("PYTHONPATH", value);
        }
        Ok(None) => {}
        Err(_) => return ExecutionResult::Error,
    }

    let stream = || output.and_then(|file| file.try_clone().ok());
    cmd.stdin(Stdio::null());
    cmd.stdout(stream().map_or_else(Stdio::null, Stdio::from));
    cmd.stderr(stream().map_or_else(Stdio::null, Stdio::from));
    #[cfg(unix)]
    cmd.process_group(0);

    #[cfg(unix)]
    let (mut child, mut group) =
        match super::safety::ProcessGroup::spawn(|| cmd.spawn(), |child| child.id()) {
            Ok(spawned) => spawned,
            Err(_) => return ExecutionResult::Error,
        };
    // `_tree` stops the descendants of the test command when it drops, at
    // the end of this function: before the caller restores the file.
    #[cfg(windows)]
    let (mut child, _tree) =
        match super::safety::ProcessTree::spawn(|| cmd.spawn(), |child| child.id()) {
            Ok(spawned) => spawned,
            Err(_) => return ExecutionResult::Error,
        };
    #[cfg(not(any(unix, windows)))]
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return ExecutionResult::Error,
    };

    let waited = match limit {
        Some(limit) => timeout(limit, child.wait()).await,
        None => Ok(child.wait().await),
    };
    let status = match waited {
        Ok(Ok(status)) if status.success() => ExecutionResult::Success,
        Ok(Ok(_)) => ExecutionResult::Failed,
        Ok(Err(_)) => ExecutionResult::Error,
        Err(_) => {
            // Kill the group before the wait call, while the leader still
            // holds the group id.
            #[cfg(unix)]
            if let Some(group) = &group {
                group.kill();
            }
            let _ = child.kill().await;
            ExecutionResult::Timeout
        }
    };

    // A descendant of the test command can write a source file later. Stop
    // each process of the group before the caller restores the file. The
    // group stays registered during the wait. The drop removes it.
    #[cfg(unix)]
    if let Some(group) = group.as_mut() {
        group.kill();
        let start = Instant::now();
        while group.exists() && start.elapsed() < super::safety::PROCESS_GROUP_EXIT_LIMIT {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        group.confirm_exit();
    }
    #[cfg(unix)]
    drop(group);
    status
}

/// Execute a command with a timeout.
///
/// On Unix, the command must be the leader of its own process group. This
/// function stops each process of the group before it returns, also the
/// processes that the command left in the background.
fn execute_with_timeout(cmd: &mut Command, timeout: Duration) -> ExecutionResult {
    let start = Instant::now();

    #[cfg(unix)]
    let (mut child, mut group) =
        match super::safety::ProcessGroup::spawn(|| cmd.spawn(), |child| Some(child.id())) {
            Ok(spawned) => spawned,
            Err(_) => return ExecutionResult::Error,
        };
    #[cfg(windows)]
    let (mut child, _tree) =
        match super::safety::ProcessTree::spawn(|| cmd.spawn(), |child| Some(child.id())) {
            Ok(spawned) => spawned,
            Err(_) => return ExecutionResult::Error,
        };
    #[cfg(not(any(unix, windows)))]
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return ExecutionResult::Error,
    };

    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break if status.success() {
                    ExecutionResult::Success
                } else {
                    ExecutionResult::Failed
                };
            }
            Ok(None) => {
                if start.elapsed() > timeout {
                    // Kill the group before the wait call, while the leader
                    // still holds the group id.
                    #[cfg(unix)]
                    if let Some(group) = &group {
                        group.kill();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break ExecutionResult::Timeout;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break ExecutionResult::Error,
        }
    };
    // The group stays registered during the wait. The drop removes it.
    #[cfg(unix)]
    if let Some(group) = group.as_mut() {
        group.kill();
        group.wait_for_exit();
    }
    #[cfg(unix)]
    drop(group);
    result
}

/// Detect the appropriate test command for a project.
pub fn detect_test_command(path: &Path) -> Option<String> {
    // Rust (Cargo)
    if path.join("Cargo.toml").exists() {
        return Some("cargo test".to_string());
    }

    // Go
    if path.join("go.mod").exists() {
        return Some("go test ./...".to_string());
    }

    // Node.js / JavaScript / TypeScript
    if path.join("package.json").exists() {
        // Check for common test runners
        if let Ok(content) = std::fs::read_to_string(path.join("package.json")) {
            if content.contains("\"jest\"") {
                return Some("npx jest".to_string());
            }
            if content.contains("\"vitest\"") {
                return Some("npx vitest run".to_string());
            }
            if content.contains("\"mocha\"") {
                return Some("npx mocha".to_string());
            }
        }
        return Some("npm test".to_string());
    }

    // Python
    if path.join("pytest.ini").exists()
        || path.join("pyproject.toml").exists()
        || path.join("setup.py").exists()
    {
        return Some("pytest".to_string());
    }
    if path.join("tox.ini").exists() {
        return Some("tox".to_string());
    }

    // Ruby
    if path.join("Gemfile").exists() {
        if path.join("spec").exists() {
            return Some("bundle exec rspec".to_string());
        }
        if path.join("test").exists() {
            return Some("bundle exec rake test".to_string());
        }
    }

    // Java (Maven)
    if path.join("pom.xml").exists() {
        return Some("mvn test".to_string());
    }

    // Java (Gradle)
    if path.join("build.gradle").exists() || path.join("build.gradle.kts").exists() {
        return Some("./gradlew test".to_string());
    }

    // .NET (glob for *.csproj / *.sln since names vary)
    if has_file_with_extension(path, "csproj") || has_file_with_extension(path, "sln") {
        return Some("dotnet test".to_string());
    }

    None
}

/// Detect the command that compiles the code and the tests of a project. A
/// language without a compiler has no command. The order of the projects is the
/// order of `detect_test_command`.
pub fn detect_build_command(path: &Path) -> Option<String> {
    let command = match detect_test_command(path)?.as_str() {
        "cargo test" => "cargo test --no-run",
        // `-run` selects no test, thus the command only compiles.
        "go test ./..." => "go test -run \"^$\" ./...",
        "mvn test" => "mvn test-compile",
        "./gradlew test" => "./gradlew testClasses",
        "dotnet test" => "dotnet build",
        _ => return None,
    };
    Some(command.to_string())
}

/// Check if a directory contains any file with the given extension.
fn has_file_with_extension(dir: &Path, extension: &str) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries
        .filter_map(|e| e.ok())
        .any(|entry| entry.path().extension().is_some_and(|ext| ext == extension))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::AtomicUsize;
    use tempfile::TempDir;

    #[test]
    fn test_executor_config_default() {
        let config = ExecutorConfig::default();
        assert_eq!(config.test_command, "cargo test");
        assert_eq!(config.timeout_secs, 30);
        assert!(!config.capture_output);
    }

    #[test]
    fn test_executor_config_builder() {
        let config = ExecutorConfig::with_command("npm test")
            .timeout(60)
            .capture_output(true);

        assert_eq!(config.test_command, "npm test");
        assert_eq!(config.timeout_secs, 60);
        assert!(config.capture_output);
    }

    #[test]
    fn test_detect_test_command_cargo() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("Cargo.toml"), "[package]").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("cargo test".to_string()));
    }

    #[test]
    fn test_detect_test_command_go() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("go.mod"), "module test").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("go test ./...".to_string()));
    }

    #[test]
    fn test_detect_test_command_npm() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("package.json"), r#"{"name": "test"}"#).unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("npm test".to_string()));
    }

    #[test]
    fn test_detect_test_command_jest() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(
            temp_dir.path().join("package.json"),
            r#"{"devDependencies": {"jest": "^29"}}"#,
        )
        .unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("npx jest".to_string()));
    }

    #[test]
    fn test_detect_test_command_pytest() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("pytest.ini"), "[pytest]").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("pytest".to_string()));
    }

    #[test]
    fn test_detect_test_command_maven() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("pom.xml"), "<project/>").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("mvn test".to_string()));
    }

    #[test]
    fn test_detect_test_command_none() {
        let temp_dir = TempDir::new().unwrap();
        let cmd = detect_test_command(temp_dir.path());
        assert!(cmd.is_none());
    }

    #[test]
    fn test_executor_new() {
        let config = ExecutorConfig::default();
        let executor = MutantExecutor::new(config);
        assert_eq!(executor.config().test_command, "cargo test");
    }

    #[test]
    fn test_execute_with_timeout_success() {
        let mut cmd = Command::new("true");
        let result = execute_with_timeout(&mut cmd, Duration::from_secs(5));
        assert!(matches!(result, ExecutionResult::Success));
    }

    #[test]
    fn test_execute_with_timeout_failed() {
        let mut cmd = Command::new("false");
        let result = execute_with_timeout(&mut cmd, Duration::from_secs(5));
        assert!(matches!(result, ExecutionResult::Failed));
    }

    #[test]
    fn test_execute_with_timeout_timeout() {
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let result = execute_with_timeout(&mut cmd, Duration::from_millis(100));
        assert!(matches!(result, ExecutionResult::Timeout));
    }

    #[test]
    fn test_execute_with_timeout_error() {
        let mut cmd = Command::new("nonexistent_command_12345");
        let result = execute_with_timeout(&mut cmd, Duration::from_secs(5));
        assert!(matches!(result, ExecutionResult::Error));
    }

    // --- ExecutorConfig additional tests ---

    #[test]
    fn test_executor_config_jobs() {
        let config = ExecutorConfig::with_command("cargo test").jobs(8);
        assert_eq!(config.jobs, 8);
    }

    #[test]
    fn test_executor_config_effective_jobs() {
        let config = ExecutorConfig::with_command("cargo test").jobs(4);
        assert_eq!(config.effective_jobs(), 4);

        let config = ExecutorConfig::with_command("cargo test").jobs(0);
        assert!(config.effective_jobs() >= 1);
    }

    #[test]
    fn test_executor_config_progress_callback() {
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_clone = Arc::clone(&counter);

        let config =
            ExecutorConfig::with_command("cargo test").progress_callback(move |_progress| {
                counter_clone.fetch_add(1, Ordering::Relaxed);
            });

        assert!(config.progress_callback.is_some());
    }

    #[test]
    fn test_executor_config_debug() {
        let config = ExecutorConfig::with_command("cargo test")
            .jobs(4)
            .timeout(60)
            .capture_output(true);

        let debug_str = format!("{:?}", config);
        assert!(debug_str.contains("cargo test"));
        assert!(debug_str.contains("60"));
        assert!(debug_str.contains("4"));
    }

    // --- AsyncMutantExecutor tests ---

    #[test]
    fn test_async_executor_new() {
        let config = ExecutorConfig::with_command("cargo test").jobs(4);
        let executor = AsyncMutantExecutor::new(config);

        assert_eq!(executor.config().test_command, "cargo test");
        assert!(!executor.is_shutdown());
    }

    #[test]
    fn test_async_executor_shutdown() {
        let config = ExecutorConfig::default();
        let executor = AsyncMutantExecutor::new(config);

        assert!(!executor.is_shutdown());
        executor.shutdown();
        assert!(executor.is_shutdown());
    }

    #[tokio::test]
    async fn test_async_executor_execute_empty() {
        let config = ExecutorConfig::with_command("true").jobs(2);
        let executor = AsyncMutantExecutor::new(config);

        let results = executor
            .execute_mutants(&[], &HashMap::new())
            .await
            .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn test_async_executor_execute_single() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 42;").unwrap();

        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );

        let config = ExecutorConfig::with_command("true").jobs(1).timeout(5);
        let executor = AsyncMutantExecutor::new(config);

        let result = executor
            .execute_mutant(&mutant, b"let x = 42;")
            .await
            .unwrap();

        // "true" always succeeds, so mutant survives
        assert_eq!(result.status, MutantStatus::Survived);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_async_executor_skips_a_file_with_a_hard_link() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 42;").unwrap();
        fs::hard_link(&file_path, temp_dir.path().join("other.rs")).unwrap();
        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );
        let executor = AsyncMutantExecutor::new(ExecutorConfig::with_command("true").jobs(1));

        let result = executor
            .execute_mutant(&mutant, b"let x = 42;")
            .await
            .unwrap();

        assert_eq!(result.status, MutantStatus::Skipped);
        assert_eq!(fs::read(&file_path).unwrap(), b"let x = 42;");
    }

    #[tokio::test]
    async fn test_async_executor_execute_killed() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 42;").unwrap();

        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );

        let config = ExecutorConfig::with_command("false").jobs(1).timeout(5);
        let executor = AsyncMutantExecutor::new(config);

        let result = executor
            .execute_mutant(&mutant, b"let x = 42;")
            .await
            .unwrap();

        // "false" always fails, so mutant is killed
        assert_eq!(result.status, MutantStatus::Killed);
    }

    #[tokio::test]
    async fn test_async_executor_execute_multiple_parallel() {
        let temp_dir = TempDir::new().unwrap();

        // Create multiple files
        let file1 = temp_dir.path().join("test1.rs");
        let file2 = temp_dir.path().join("test2.rs");
        fs::write(&file1, b"let a = 1;").unwrap();
        fs::write(&file2, b"let b = 2;").unwrap();

        let mutants = vec![
            Mutant::new("mut-1", &file1, "CRR", 1, 1, "1", "0", "desc", (8, 9)),
            Mutant::new("mut-2", &file2, "CRR", 1, 1, "2", "0", "desc", (8, 9)),
        ];

        let mut sources = HashMap::new();
        sources.insert(file1.clone(), b"let a = 1;".to_vec());
        sources.insert(file2.clone(), b"let b = 2;".to_vec());

        let config = ExecutorConfig::with_command("true").jobs(2);
        let executor = AsyncMutantExecutor::new(config);

        let results = executor.execute_mutants(&mutants, &sources).await.unwrap();

        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_work_items_share_one_source_allocation_per_file() {
        let path = PathBuf::from("test.rs");
        let mutants = vec![
            Mutant::new("mut-1", &path, "CRR", 1, 1, "1", "0", "desc", (0, 1)),
            Mutant::new("mut-2", &path, "CRR", 1, 1, "2", "0", "desc", (2, 3)),
        ];
        let mut sources = HashMap::new();
        sources.insert(path, b"1 2".to_vec());

        let items = build_work_items(&mutants, &sources);

        assert_eq!(items.len(), 2);
        assert!(Arc::ptr_eq(&items[0].source, &items[1].source));
    }

    #[test]
    fn test_work_items_interleave_files_for_parallel_workers() {
        let path_a = PathBuf::from("a.rs");
        let path_b = PathBuf::from("b.rs");
        let mutants = vec![
            Mutant::new("a-1", &path_a, "CRR", 1, 1, "1", "0", "desc", (0, 1)),
            Mutant::new("a-2", &path_a, "CRR", 2, 1, "2", "0", "desc", (2, 3)),
            Mutant::new("b-1", &path_b, "CRR", 1, 1, "1", "0", "desc", (0, 1)),
            Mutant::new("b-2", &path_b, "CRR", 2, 1, "2", "0", "desc", (2, 3)),
        ];
        let sources = HashMap::from([(path_a, b"1 2".to_vec()), (path_b, b"1 2".to_vec())]);

        let items = build_work_items(&mutants, &sources);
        let popped_paths: Vec<_> = items
            .iter()
            .rev()
            .take(2)
            .map(|item| &item.mutant.file_path)
            .collect();

        assert_ne!(popped_paths[0], popped_paths[1]);
    }

    #[tokio::test]
    async fn test_async_executor_file_restoration() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        let original = b"let x = 42;";
        fs::write(&file_path, original).unwrap();

        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );

        let config = ExecutorConfig::with_command("true").jobs(1);
        let executor = AsyncMutantExecutor::new(config);

        let _ = executor.execute_mutant(&mutant, original).await;

        // File should be restored to original
        let content = fs::read(&file_path).unwrap();
        assert_eq!(content, original);
    }

    #[tokio::test]
    async fn test_async_executor_progress_callback() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 42;").unwrap();

        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );

        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_clone = Arc::clone(&callback_count);

        let mut sources = HashMap::new();
        sources.insert(file_path.clone(), b"let x = 42;".to_vec());

        let config = ExecutorConfig::with_command("true")
            .jobs(1)
            .progress_callback(move |_| {
                callback_count_clone.fetch_add(1, Ordering::Relaxed);
            });

        let executor = AsyncMutantExecutor::new(config);
        let _ = executor.execute_mutants(&[mutant], &sources).await;

        assert_eq!(callback_count.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn test_async_executor_timeout() {
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 42;").unwrap();

        let mutant = Mutant::new(
            "mut-1",
            &file_path,
            "CRR",
            1,
            1,
            "42",
            "0",
            "test mutation",
            (8, 10),
        );

        // Command that sleeps longer than timeout
        let config = ExecutorConfig::with_command("sleep 10").jobs(1).timeout(1);
        let executor = AsyncMutantExecutor::new(config);

        let result = executor
            .execute_mutant(&mutant, b"let x = 42;")
            .await
            .unwrap();

        assert_eq!(result.status, MutantStatus::Timeout);
    }

    /// Each worker has a copy with the files `a.txt` and `b.txt`. The test
    /// command fails if the two files have a mutant at the same time.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_a_tree_has_one_mutant_at_a_time() {
        for (trees, jobs) in [(1, 4), (3, 4)] {
            let directories: Vec<TempDir> = (0..trees).map(|_| TempDir::new().unwrap()).collect();
            for directory in &directories {
                fs::write(directory.path().join("a.txt"), "1").unwrap();
                fs::write(directory.path().join("b.txt"), "1").unwrap();
            }
            let mutants: Vec<Mutant> = (0..12)
                .map(|number| {
                    let file = ["a.txt", "b.txt"][number % 2];
                    Mutant::new(number.to_string(), file, "CRR", 1, 1, "1", "0", "", (0, 1))
                })
                .collect();
            let sources = ["a.txt", "b.txt"]
                .map(|name| (PathBuf::from(name), b"1".to_vec()))
                .into();
            let config =
                ExecutorConfig::with_command("sleep 0.02; [ \"$(cat a.txt b.txt)\" != 00 ]")
                    .jobs(jobs)
                    .working_dirs(
                        directories
                            .iter()
                            .map(|directory| directory.path().to_path_buf())
                            .collect(),
                    );

            let results = AsyncMutantExecutor::new(config)
                .execute_mutants(&mutants, &sources)
                .await
                .unwrap();

            assert_eq!(results.len(), 12);
            assert!(results
                .iter()
                .all(|result| result.status == MutantStatus::Survived));
        }
    }

    #[test]
    fn test_the_number_of_workers() {
        let trees = |count: usize| vec![PathBuf::from("x"); count];
        let workers = |jobs: usize, directories: Vec<PathBuf>| {
            ExecutorConfig::with_command("true")
                .jobs(jobs)
                .working_dirs(directories)
                .workers()
                .len()
        };
        assert_eq!(workers(8, Vec::new()), 1);
        assert_eq!(workers(8, trees(3)), 3);
        assert_eq!(workers(2, trees(3)), 2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_a_command_that_fails_without_a_mutant_stops_the_run() {
        let directory = TempDir::new().unwrap();
        let config = || ExecutorConfig::with_command("true").working_dir(directory.path());

        let mut failing_test = config();
        failing_test.test_command = "echo the reason; echo more >&2; false".to_string();
        let error = AsyncMutantExecutor::new(failing_test)
            .check_clean_code()
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("the reason\nmore"), "{error}");

        let failing_build = config().build_command(Some("exit 3".to_string()));
        assert!(AsyncMutantExecutor::new(failing_build)
            .check_clean_code()
            .await
            .is_err());
        assert!(AsyncMutantExecutor::new(config())
            .check_clean_code()
            .await
            .is_ok());
    }

    /// The time of the clean run tells that each mutant would get a timeout.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_tests_that_are_slower_than_the_timeout_stop_the_run() {
        let config = ExecutorConfig::with_command("sleep 1.1").timeout(1);
        let with_build = config.clone().build_command(Some("true".to_string()));

        let error = AsyncMutantExecutor::new(with_build)
            .check_clean_code()
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("--timeout"), "{error}");
        assert!(AsyncMutantExecutor::new(config)
            .check_clean_code()
            .await
            .is_ok());
    }

    #[test]
    fn test_detect_build_command() {
        for (file, command) in [
            ("Cargo.toml", Some("cargo test --no-run")),
            ("go.mod", Some("go test -run \"^$\" ./...")),
            ("pom.xml", Some("mvn test-compile")),
            ("build.gradle", Some("./gradlew testClasses")),
            ("App.csproj", Some("dotnet build")),
            ("pyproject.toml", None),
            ("package.json", None),
        ] {
            let directory = TempDir::new().unwrap();
            fs::write(directory.path().join(file), "{}").unwrap();
            assert_eq!(
                detect_build_command(directory.path()).as_deref(),
                command,
                "{file}"
            );
        }
    }

    #[tokio::test]
    async fn test_run_tests_async_success() {
        let config = ExecutorConfig::with_command("true");
        let status = run_tests_async(&config).await;
        assert_eq!(status, MutantStatus::Survived);
    }

    #[tokio::test]
    async fn test_run_tests_async_failed() {
        let config = ExecutorConfig::with_command("false");
        let status = run_tests_async(&config).await;
        assert_eq!(status, MutantStatus::Killed);
    }

    #[tokio::test]
    async fn test_run_tests_async_timeout() {
        let config = ExecutorConfig::with_command("sleep 10").timeout(1);
        let status = run_tests_async(&config).await;
        assert_eq!(status, MutantStatus::Timeout);
    }

    #[tokio::test]
    async fn test_run_tests_async_error() {
        let config = ExecutorConfig::with_command("nonexistent_command_12345");
        let status = run_tests_async(&config).await;
        // Shell returns non-zero exit code for command not found, which counts as Killed
        assert_eq!(status, MutantStatus::Killed);
    }

    #[tokio::test]
    async fn test_run_tests_async_timeout_kills_child() {
        // The command runs for much longer than the timeout. If the function
        // did not stop the command, the function would wait for 60 seconds
        // and give a different status.
        //
        // The test does not make sure that the command wrote a file before
        // the timeout: the start time of a process depends on the load.
        let config = ExecutorConfig::with_command("sleep 60").timeout(1);
        let started = Instant::now();
        let status = run_tests_async(&config).await;

        assert_eq!(status, MutantStatus::Timeout);
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[tokio::test]
    async fn test_arc_unwrap_fallback() {
        // Verify execute_mutants does not panic even in edge cases.
        // An empty mutants list triggers early return; a single-mutant run
        // exercises the Arc::try_unwrap path.
        let temp_dir = TempDir::new().unwrap();
        let file_path = temp_dir.path().join("test.rs");
        fs::write(&file_path, b"let x = 1;").unwrap();

        let mutant = Mutant::new(
            "mut-arc",
            &file_path,
            "CRR",
            1,
            1,
            "1",
            "0",
            "arc test",
            (8, 9),
        );

        let mut sources = HashMap::new();
        sources.insert(file_path.clone(), b"let x = 1;".to_vec());

        let config = ExecutorConfig::with_command("true").jobs(1).timeout(5);
        let executor = AsyncMutantExecutor::new(config);

        // Should not panic
        let results = executor.execute_mutants(&[mutant], &sources).await.unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_detect_test_command_csproj() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("MyApp.csproj"), "<Project/>").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("dotnet test".to_string()));
    }

    #[test]
    fn test_detect_test_command_sln() {
        let temp_dir = TempDir::new().unwrap();
        fs::write(temp_dir.path().join("MySolution.sln"), "").unwrap();

        let cmd = detect_test_command(temp_dir.path());
        assert_eq!(cmd, Some("dotnet test".to_string()));
    }

    #[test]
    fn test_has_file_with_extension() {
        let temp_dir = TempDir::new().unwrap();
        assert!(!has_file_with_extension(temp_dir.path(), "csproj"));

        fs::write(temp_dir.path().join("App.csproj"), "").unwrap();
        assert!(has_file_with_extension(temp_dir.path(), "csproj"));
        assert!(!has_file_with_extension(temp_dir.path(), "sln"));
    }
}
