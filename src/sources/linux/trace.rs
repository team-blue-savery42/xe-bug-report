// SPDX-License-Identifier: MIT
//! `--trace` on Linux: a `trace-cmd` recording of the GPU driver, scheduler and fence tracepoints.
//!
//! The event systems are the `xe` and `i915` drivers, the DRM scheduler xe submits through
//! (`gpu_scheduler`), `dma_fence` (a hang shows as a fence that never signals) and `drm` (vblank),
//! with `sched:sched_switch` for the CPU side; only the ones this kernel has are enabled. Recording
//! goes into the kernel's ring buffer (`trace-cmd start`), so the newest events survive when it
//! fills, which is what a hang needs. `trace-cmd extract` writes the `.dat` file and `trace-cmd
//! reset -b <size>` always runs afterwards, so tracing is left off and the ring buffer back at the
//! size it had before; a plain `reset` leaves it at the recording size (192 MiB on 12 CPUs).
//! Ctrl+C or SIGTERM during the recording ends the recording early instead of the process. tracefs
//! needs root. The log and the rows are those of [`crate::sources::trace`].

use std::path::Path;
use std::time::Duration;

use crate::bundle::source::{Gate, Source, TraceRecording};
use crate::sources::trace;

/// The tracepoint systems enabled where the kernel has them.
pub const EVENT_SYSTEMS: &[&str] = &["xe", "i915", "gpu_scheduler", "dma_fence", "drm"];
/// Single events enabled as well: CPU scheduling, to see what the submitting threads did.
pub const EXTRA_EVENTS: &[&str] = &["sched:sched_switch"];
/// The events directories of tracefs, at its own mount point and under debugfs.
pub const TRACEFS_EVENT_DIRS: &[&str] = &["/sys/kernel/tracing/events", "/sys/kernel/debug/tracing/events"];
/// The file name of the trace `trace-cmd extract` writes.
pub const DAT_NAME: &str = "gpu-trace.dat";
/// The extension of a trace kept next to the archive.
pub const EXTENSION: &str = "dat";
/// The bundle entry with the trace.
pub const DAT_REL_PATH: &str = "tools/gpu-trace.dat";
/// Ring buffer for all CPUs together, in KiB; split evenly between the CPUs.
const BUFFER_TOTAL_KIB: u64 = 256 * 1024;
/// Smallest and largest ring buffer per CPU, in KiB.
const BUFFER_PER_CPU_KIB: (u64, u64) = (1024, 16 * 1024);
/// Time each `trace-cmd` call gets except `extract`.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// Time `trace-cmd extract` gets: it copies every CPU's buffer.
pub const EXTRACT_TIMEOUT: Duration = Duration::from_secs(180);

/// The ring buffer per CPU for `cpus` CPUs, in KiB: [`BUFFER_TOTAL_KIB`] split evenly, within
/// [`BUFFER_PER_CPU_KIB`].
#[must_use]
pub fn buffer_kib(cpus: usize) -> u64 {
    let cpus = u64::try_from(cpus.max(1)).unwrap_or(u64::MAX);
    (BUFFER_TOTAL_KIB / cpus).clamp(BUFFER_PER_CPU_KIB.0, BUFFER_PER_CPU_KIB.1)
}

/// The [`EVENT_SYSTEMS`] that `events_dir` (a tracefs `events` directory) has.
#[must_use]
pub fn present_systems(events_dir: &Path) -> Vec<&'static str> {
    EVENT_SYSTEMS.iter().copied().filter(|system| events_dir.join(system).is_dir()).collect()
}

/// `trace-cmd start -b <kib> -e <system>... -e sched:sched_switch`.
#[must_use]
pub fn start_argv(systems: &[&str], buffer_kib: u64) -> Vec<String> {
    let mut argv = vec!["trace-cmd".to_owned(), "start".to_owned(), "-b".to_owned(), buffer_kib.to_string()];
    for event in systems.iter().chain(EXTRA_EVENTS) {
        argv.extend(["-e".to_owned(), (*event).to_owned()]);
    }
    argv
}

/// `trace-cmd <words>`.
fn trace_cmd(words: &[&str]) -> Vec<String> {
    std::iter::once("trace-cmd").chain(words.iter().copied()).map(str::to_owned).collect()
}

/// `trace-cmd stop`: stops recording, keeps the buffers.
#[must_use]
pub fn stop_argv() -> Vec<String> {
    trace_cmd(&["stop"])
}

/// `trace-cmd extract -o <dat>`.
#[must_use]
pub fn extract_argv(dat: &Path) -> Vec<String> {
    let mut argv = trace_cmd(&["extract", "-o"]);
    argv.push(dat.to_string_lossy().into_owned());
    argv
}

/// `trace-cmd reset`: disables every event and clears the buffers; with `buffer_kib`, also sets
/// the ring buffer per CPU back to that size (a plain reset keeps the recording size).
#[must_use]
pub fn reset_argv(buffer_kib: Option<u64>) -> Vec<String> {
    let mut argv = trace_cmd(&["reset"]);
    if let Some(kib) = buffer_kib {
        argv.extend(["-b".to_owned(), kib.to_string()]);
    }
    argv
}

/// The ring buffer size per CPU in KiB from tracefs `buffer_size_kb`: the number, or the
/// `expanded` size of a buffer the kernel has not grown yet (`7 (expanded: 1408)`).
#[must_use]
pub fn parse_buffer_size_kib(text: &str) -> Option<u64> {
    let text = text.trim();
    let number = |s: &str| s.trim().trim_end_matches(')').parse::<u64>().ok();
    match text.split_once("(expanded:") {
        Some((_, expanded)) => number(expanded),
        None => number(text),
    }
}

/// Records the trace into `dir` for `duration` (less on Ctrl+C or SIGTERM), printing `notice`
/// lines for the person at the terminal, including one when there is no trace, so nobody reproduces
/// the problem for a recording that is not running.
pub fn record(duration: Duration, dir: &Path, notice: impl Fn(&str)) -> TraceRecording {
    use std::fmt::Write as _;
    use std::time::Instant;

    use crate::procio::{ChildOutcome, run_child};
    use crate::sys::unix::InterruptGuard;
    use crate::units::Bytes;

    /// How often the wait checks for an interrupt.
    const POLL: Duration = Duration::from_millis(200);
    /// Largest `trace-cmd` output kept.
    const OUTPUT_MAX: Bytes = Bytes::kib(64);

    let not_recorded = |reason: &str| {
        notice(&format!("not recording a GPU trace: {reason}"));
        TraceRecording { log: format!("not recorded: {reason}\n"), file: None }
    };
    if !super::system::is_root() {
        return not_recorded("tracefs needs root");
    }
    let Some(events_dir) = TRACEFS_EVENT_DIRS.iter().map(Path::new).find(|dir| dir.is_dir()) else {
        return not_recorded("tracefs is not mounted (/sys/kernel/tracing)");
    };
    let systems = present_systems(events_dir);
    if systems.is_empty() {
        return not_recorded(&format!(
            "the kernel has none of the event systems {}",
            EVENT_SYSTEMS.join(", ")
        ));
    }
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let start_argv = start_argv(&systems, buffer_kib(cpus));
    let mut log = format!("event systems: {}; also {}\n", systems.join(", "), EXTRA_EVENTS.join(", "));
    let size_file = events_dir.with_file_name("buffer_size_kb");
    let size = crate::procio::read_file_bounded(&size_file, Bytes(64), crate::bundle::source::Keep::Head);
    let before = parse_buffer_size_kib(&String::from_utf8_lossy(&size.data));
    match before {
        Some(kib) => {
            let _ = writeln!(log, "ring buffer before: {kib} KiB per CPU");
        }
        None => {
            let _ = writeln!(
                log,
                "ring buffer before: unknown ({}); reset keeps the recording size",
                size_file.display()
            );
        }
    }
    let ok = |result: &crate::procio::ChildResult| matches!(result.outcome, ChildOutcome::Exited(0));
    let call = |log: &mut String, argv: &[String], timeout: Duration| {
        let result = run_child(argv, timeout, OUTPUT_MAX);
        log.push_str(&trace::format_call(argv, &result, "trace-cmd"));
        result
    };
    let guard = InterruptGuard::install();
    let start = call(&mut log, &start_argv, CALL_TIMEOUT);
    let mut file = None;
    if ok(&start) {
        notice(&format!(
            "recording a GPU trace for {} s; reproduce the problem now (Ctrl+C stops the recording early)",
            duration.as_secs()
        ));
        let started = Instant::now();
        while !guard.seen() {
            let left = duration.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(POLL));
        }
        log.push_str(&trace::format_duration(started.elapsed(), guard.signal_name()));
        notice("stopping the trace");
        call(&mut log, &stop_argv(), CALL_TIMEOUT);
        let dat = dir.join(DAT_NAME);
        if ok(&call(&mut log, &extract_argv(&dat), EXTRACT_TIMEOUT)) {
            file = Some(dat);
        }
    }
    // Also after a failed start, which may have enabled part of the events.
    if !matches!(start.outcome, ChildOutcome::NotFound) {
        call(&mut log, &reset_argv(before), CALL_TIMEOUT);
    }
    if file.is_none() {
        let what = if ok(&start) {
            "the GPU trace was not saved"
        } else {
            "not recording a GPU trace: trace-cmd start failed"
        };
        notice(&format!("{what}; see {}", trace::LOG_REL_PATH));
    }
    let _ = writeln!(log, "trace-cmd report <file> prints the events; KernelShark shows them on a timeline");
    TraceRecording { log, file }
}

/// The `--trace` rows on Linux; both need root, which `available` checks.
#[must_use]
pub fn sources(recording: &TraceRecording, available: fn() -> bool) -> Vec<Source> {
    trace::sources(
        recording,
        (
            "The trace-cmd calls of --trace, their output and how long the recording ran.",
            DAT_REL_PATH,
            "Tracepoints of the GPU drivers, scheduler and fences recorded by --trace.",
        ),
        Gate::Root,
        available,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "trace_tests.rs"]
mod tests;
