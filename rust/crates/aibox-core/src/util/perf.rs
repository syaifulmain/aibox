//! CPU-time timing helper for performance guards.
//!
//! A plain wall-clock average flakes when a busy machine preempts the test
//! process mid-run. These guards measure the thread's CPU time instead, which
//! excludes scheduler descheduling while still catching a real algorithmic
//! regression, and take the fastest of several batches to absorb cache and
//! frequency noise. The helper is public so integration tests can apply the
//! same stable measurement as the in-crate guards.

use std::time::{Duration, Instant};

/// This thread's user plus system CPU time, or `None` when the platform has no
/// thread CPU clock (the caller then falls back to wall time).
fn thread_cpu_time() -> Option<Duration> {
    #[cfg(target_os = "linux")]
    unsafe {
        let mut timespec = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // `CLOCK_THREAD_CPUTIME_ID` ignores host load and preemption, so a
        // parallel suite cannot inflate the sample.
        if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut timespec) == 0 {
            let seconds = u64::try_from(timespec.tv_sec).ok()?;
            let nanoseconds = u32::try_from(timespec.tv_nsec).ok()?;
            return Some(Duration::new(seconds, nanoseconds));
        }
    }
    None
}

/// Runs `batch_count` batches of `iterations` calls and returns the smallest
/// average CPU duration per call.
pub fn best_cpu_average_duration(
    batch_count: u32,
    iterations: u32,
    mut operation: impl FnMut(),
) -> Duration {
    assert!(batch_count > 0, "batch_count must be positive");
    assert!(iterations > 0, "iterations must be positive");

    let mut best = Duration::MAX;
    for _ in 0..batch_count {
        let wall_start = Instant::now();
        let cpu_start = thread_cpu_time();
        for _ in 0..iterations {
            operation();
        }
        let elapsed = match (cpu_start, thread_cpu_time()) {
            (Some(start), Some(end)) => end.saturating_sub(start),
            _ => wall_start.elapsed(),
        };
        best = best.min(elapsed / iterations);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_cpu_average_runs_every_call_and_stays_bounded() {
        let mut calls = 0u32;
        let best = best_cpu_average_duration(3, 4, || calls += 1);
        assert_eq!(calls, 12);
        assert!(best < Duration::from_secs(1));
    }
}
