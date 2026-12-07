// SPDX-License-Identifier: MIT
//! `--trace` on Windows: a Windows Performance Recorder trace of the GPU.
//!
//! WPR's built-in `GPU` profile records the DxgKrnl scheduling, memory and present events that
//! GPUView and Windows Performance Analyzer read for hangs and TDRs; `Video` adds the media
//! pipeline at its light detail level. The verbose `Video` level more than doubles the trace (about
//! 400 MiB instead of 200 MiB for 60 s on an idle desktop) and makes `wpr -stop` take 20 s or
//! more. WPR needs an
//! elevated prompt. A WPR session is system-wide and keeps recording until it is stopped, so Ctrl+C
//! during the recording ends the recording early instead of ending the process, and a failed stop
//! is followed by `wpr -cancel`. The log and the rows are those of [`crate::sources::trace`].

use std::path::Path;
use std::time::Duration;

use crate::bundle::source::{Gate, Source, TraceRecording};
use crate::sources::trace;

/// The built-in WPR profiles recorded.
pub const PROFILES: &[&str] = &["GPU", "Video.light"];
/// The file name of the trace WPR writes.
pub const ETL_NAME: &str = "gpu-trace.etl";
/// The extension of a trace kept next to the archive.
pub const EXTENSION: &str = "etl";
/// The bundle entry with the trace.
pub const ETL_REL_PATH: &str = "tools/gpu-trace.etl";
/// Time `wpr -start` and `wpr -cancel` get.
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Time `wpr -stop` gets: it merges the trace, which is slow on a busy system.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(180);

/// `wpr -start GPU -start Video.light -filemode`.
#[must_use]
pub fn start_argv() -> Vec<String> {
    std::iter::once("wpr")
        .chain(PROFILES.iter().flat_map(|profile| ["-start", profile]))
        .chain(["-filemode"])
        .map(str::to_owned)
        .collect()
}

/// `wpr -stop <etl>`.
#[must_use]
pub fn stop_argv(etl: &Path) -> Vec<String> {
    vec!["wpr".to_owned(), "-stop".to_owned(), etl.to_string_lossy().into_owned()]
}

/// `wpr -cancel`: ends a session without saving it.
#[must_use]
pub fn cancel_argv() -> Vec<String> {
    vec!["wpr".to_owned(), "-cancel".to_owned()]
}

/// Records the trace into `dir` for `duration` (less when Ctrl+C is pressed), printing `notice`
/// lines for the person at the console, including one when there is no trace, so nobody reproduces
/// the problem for a recording that is not running.
#[cfg(windows)]
pub fn record(duration: Duration, dir: &Path, notice: impl Fn(&str)) -> TraceRecording {
    use std::time::Instant;

    use crate::procio::{ChildOutcome, run_child};
    use crate::sys::windows::{CtrlCGuard, is_elevated};
    use crate::units::Bytes;

    /// How often the wait checks for Ctrl+C.
    const POLL: Duration = Duration::from_millis(200);
    /// Largest `wpr` output kept.
    const OUTPUT_MAX: Bytes = Bytes::kib(64);

    if !is_elevated() {
        notice("not recording a GPU trace: WPR needs an elevated (Administrator) prompt");
        return TraceRecording {
            log: "not recorded: WPR needs an elevated (Administrator) prompt\n".to_owned(),
            file: None,
        };
    }
    let start = run_child(&start_argv(), START_TIMEOUT, OUTPUT_MAX);
    let mut log = trace::format_call(&start_argv(), &start, "wpr");
    if !matches!(start.outcome, ChildOutcome::Exited(0)) {
        notice(&format!("not recording a GPU trace: wpr -start failed; see {}", trace::LOG_REL_PATH));
        return TraceRecording { log, file: None };
    }
    let guard = CtrlCGuard::install();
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
    log.push_str(&trace::format_duration(started.elapsed(), guard.seen().then_some("Ctrl+C")));
    notice("stopping the trace; WPR merges it, which can take a minute");
    let etl = dir.join(ETL_NAME);
    let stop = run_child(&stop_argv(&etl), STOP_TIMEOUT, OUTPUT_MAX);
    log.push_str(&trace::format_call(&stop_argv(&etl), &stop, "wpr"));
    if !matches!(stop.outcome, ChildOutcome::Exited(0)) {
        let cancel = run_child(&cancel_argv(), START_TIMEOUT, OUTPUT_MAX);
        log.push_str(&trace::format_call(&cancel_argv(), &cancel, "wpr"));
        notice(&format!("the GPU trace was not saved; see {}", trace::LOG_REL_PATH));
        return TraceRecording { log, file: None };
    }
    TraceRecording { log, file: Some(etl) }
}

/// The `--trace` rows on Windows; both need an elevated prompt, which `available` checks.
#[must_use]
pub fn sources(recording: &TraceRecording, available: fn() -> bool) -> Vec<Source> {
    trace::sources(
        recording,
        (
            "the WPR calls of --trace, their output and how long the recording ran",
            ETL_REL_PATH,
            "WPR GPU and light Video trace of --trace, for GPUView or Windows Performance Analyzer",
        ),
        Gate::Elevated,
        available,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "trace_tests.rs"]
mod tests;
