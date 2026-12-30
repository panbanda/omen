//! A check that the time of a test case grows in proportion to its size.

use std::time::Duration;

/// A time below this floor is too short to compare.
const FLOOR: Duration = Duration::from_millis(100);

/// The large size of a check is this multiple of the small size.
const SCALE: usize = 4;

/// The large time of a check must be less than this multiple of the small time.
const LIMIT: u32 = 8;

/// The number of runs at each size.
const RUNS: usize = 3;

/// The number of runs at each size before the check fails.
const CONFIRMING_RUNS: usize = 6;

/// The number of times that the check can double a size that is too small.
const DOUBLINGS: usize = 6;

/// The most runs of a case that has a fixed size, for one time at that size.
const MAXIMUM_ROUNDS: usize = 1 << 12;

/// Measures the processor time of the current thread. A timing case uses it
/// in place of `std::time::Instant`. A loaded machine gives a thread less
/// time, but the thread needs the same processor time for the same work.
pub(crate) struct Stopwatch(Duration);

impl Stopwatch {
    pub(crate) fn start() -> Self {
        Self(thread_time())
    }

    pub(crate) fn elapsed(&self) -> Duration {
        thread_time().saturating_sub(self.0)
    }
}

#[cfg(unix)]
fn thread_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` that the call writes.
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(result, 0, "the processor time of the thread");
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// Without a clock for the thread, the wall time since the first call.
#[cfg(not(unix))]
fn thread_time() -> Duration {
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    ORIGIN.get_or_init(std::time::Instant::now).elapsed()
}

/// Runs `run` on a new pool of one thread. The parallel work of `run` thus
/// occurs on that thread, and `Stopwatch` measures all of it.
pub(crate) fn on_one_thread<T: Send>(run: impl FnOnce() -> T + Send) -> T {
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("a thread for the timing run")
        .install(run)
}

/// Runs a timing case at `size` and at `SCALE` times that size, and checks
/// that the time grows in proportion to the size. For four times the input, a
/// linear search takes four times as long and a quadratic search sixteen
/// times. The limit of eight times is a factor of two from each, because the
/// processor time of a thread changes with the load of the machine. The
/// check uses the best time of each size.
/// `run` gives the time of the case, which it measures with `Stopwatch`.
///
/// A small size that takes less than `FLOOR` cannot show a quadratic search,
/// because the ratio of two short times is noise. The check then doubles the
/// two sizes, a maximum of `DOUBLINGS` times, and fails if the small size
/// still takes less than `FLOOR`.
pub(crate) fn assert_scales_linearly(
    label: &str,
    mut size: usize,
    run: impl Fn(usize) -> Duration + Sync,
) {
    for doubling in 0..=DOUBLINGS {
        let small = on_one_thread(|| run(size));
        if small >= FLOOR {
            return compare_sizes(label, size, small, &run);
        }
        assert!(
            doubling < DOUBLINGS,
            "{label}: {small:?} at {size} is below the floor of {FLOOR:?}; give a larger size"
        );
        size *= 2;
    }
}

/// Checks a timing case as `assert_scales_linearly` does, but only at `size`
/// and at `SCALE` times that size. A small size that takes less than `FLOOR`
/// runs many times in place of a larger size. This is the check for a case
/// that has a limit on its size, and for a case whose memory gets larger than
/// the caches of the processor.
pub(crate) fn assert_scales_linearly_at(
    label: &str,
    size: usize,
    run: impl Fn(usize) -> Duration + Sync,
) {
    let mut rounds = 1;
    let small = loop {
        let small = on_one_thread(|| rounds_of(rounds, size, &run));
        if small >= FLOOR {
            break small;
        }
        assert!(
            rounds < MAXIMUM_ROUNDS,
            "{label}: {small:?} for {rounds} runs at {size} is below the floor of {FLOOR:?}; give a larger size"
        );
        rounds *= 2;
    };
    compare_sizes(label, size, small, |size| rounds_of(rounds, size, &run));
}

/// The time of `rounds` runs of the case at `size`.
fn rounds_of(rounds: usize, size: usize, run: impl Fn(usize) -> Duration) -> Duration {
    (0..rounds).map(|_| run(size)).sum()
}

/// Compares the best time at `size` with the best time at `SCALE` times that
/// size. `small` is a time at `size`.
///
/// Each run has a new pool of one thread, which also does the parallel work of
/// the run, because `Stopwatch` measures the processor time of its thread. The
/// runs of the two sizes alternate, so that a slow period of the machine
/// affects the two sizes. A longer slow period can affect the runs of only one
/// size. Thus the check fails only when the ratio stays above the limit in
/// `CONFIRMING_RUNS` runs. More runs can only make each best time shorter, so
/// they bring the ratio nearer to the ratio of the work.
fn compare_sizes(
    label: &str,
    size: usize,
    mut small: Duration,
    run: impl Fn(usize) -> Duration + Sync,
) {
    let mut large = Duration::MAX;
    for count in 1..=CONFIRMING_RUNS {
        if count > 1 {
            small = small.min(on_one_thread(|| run(size)));
        }
        large = large.min(on_one_thread(|| run(size * SCALE)));
        if count >= RUNS && large < small * LIMIT {
            assert!(large.as_secs() < 60, "{label}: {large:?}");
            return;
        }
    }
    panic!(
        "{label}: {small:?} at {size}, {large:?} at {}",
        size * SCALE
    );
}
