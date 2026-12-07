// SPDX-License-Identifier: MIT
//! `--trace`: a Windows Performance Recorder trace of the GPU while the problem is reproduced.
//!
//! WPR's built-in `GPU` profile records the DxgKrnl scheduling, memory and present events that
//! GPUView and Windows Performance Analyzer read for hangs and TDRs; `Video` adds the media
//! pipeline at its light detail level. The verbose `Video` level more than doubles the trace (about
//! 400 MiB instead of 200 MiB for 60 s on an idle desktop) and makes `wpr -stop` take 20 s or
//! more. The trace is
//! recorded before the collection, so the collection's own work is not in it. WPR needs an
//! elevated prompt. A WPR session is system-wide and keeps recording until it is stopped, so Ctrl+C
//! during the recording ends the recording early instead of ending the process, and a failed stop
//! is followed by `wpr -cancel`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::source::{Gate, Keep, Produced, Profile, ReadOutcome, Source, Status, TraceRecording};
use crate::procio::{ChildOutcome, ChildResult, read_file_bounded};
use crate::units::Bytes;

/// The built-in WPR profiles recorded.
pub const PROFILES: &[&str] = &["GPU", "Video.light"];
/// The file name of the trace WPR writes.
pub const ETL_NAME: &str = "gpu-trace.etl";
/// Largest trace taken into the archive; a larger one is kept next to it.
pub const ETL_MAX: Bytes = Bytes::mib(512);
/// The bundle entry with the `wpr` calls and their output.
pub const LOG_REL_PATH: &str = "tools/gpu-trace.txt";
/// The bundle entry with the trace.
pub const ETL_REL_PATH: &str = "tools/gpu-trace.etl";
/// Time `wpr -start` and `wpr -cancel` get.
pub const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Time `wpr -stop` gets: it merges the trace, which is slow on a busy system.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(180);
/// Time the trace row gets to read the file.
const ETL_READ_TIMEOUT: Duration = Duration::from_secs(120);
/// The guard group of the trace rows.
const GROUP: &str = "trace";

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

/// One `wpr` call for the log: the command line, how it ended and its output, indented.
#[must_use]
pub fn format_call(argv: &[String], result: &ChildResult) -> String {
    let end = match &result.outcome {
        ChildOutcome::Exited(0) => String::new(),
        ChildOutcome::Exited(code) => format!(" (exit code {code})"),
        ChildOutcome::TimedOut => " (did not finish in time; killed)".to_owned(),
        ChildOutcome::NotFound => " (wpr not found)".to_owned(),
        ChildOutcome::SpawnFailed(error) => format!(" (could not start: {error})"),
    };
    let mut text = format!("{}:{end}\n", argv.join(" "));
    for line in String::from_utf8_lossy(&result.output).lines().filter(|line| !line.trim().is_empty()) {
        let _ = writeln!(text, "  {line}");
    }
    text
}

/// The line on how long the recording ran.
#[must_use]
pub fn format_duration(recorded: Duration, interrupted: bool) -> String {
    let early = if interrupted { ", stopped early with Ctrl+C" } else { "" };
    format!("recorded for {} s{early}\n", recorded.as_secs())
}

/// Records the trace into `dir` for `duration` (less when Ctrl+C is pressed), printing `notice`
/// lines for the person at the console, including one when there is no trace, so nobody reproduces
/// the problem for a recording that is not running.
#[cfg(windows)]
pub fn record(duration: Duration, dir: &Path, notice: impl Fn(&str)) -> TraceRecording {
    use std::time::Instant;

    use crate::procio::run_child;
    use crate::sys::windows::{CtrlCGuard, is_elevated};

    /// How often the wait checks for Ctrl+C.
    const POLL: Duration = Duration::from_millis(200);
    /// Largest `wpr` output kept.
    const OUTPUT_MAX: Bytes = Bytes::kib(64);

    if !is_elevated() {
        notice("not recording a GPU trace: WPR needs an elevated (Administrator) prompt");
        return TraceRecording {
            log: "not recorded: WPR needs an elevated (Administrator) prompt\n".to_owned(),
            etl: None,
        };
    }
    let start = run_child(&start_argv(), START_TIMEOUT, OUTPUT_MAX);
    let mut log = format_call(&start_argv(), &start);
    if !matches!(start.outcome, ChildOutcome::Exited(0)) {
        notice(&format!("not recording a GPU trace: wpr -start failed; see {LOG_REL_PATH}"));
        return TraceRecording { log, etl: None };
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
    log.push_str(&format_duration(started.elapsed(), guard.seen()));
    notice("stopping the trace; WPR merges it, which can take a minute");
    let etl = dir.join(ETL_NAME);
    let stop = run_child(&stop_argv(&etl), STOP_TIMEOUT, OUTPUT_MAX);
    log.push_str(&format_call(&stop_argv(&etl), &stop));
    if !matches!(stop.outcome, ChildOutcome::Exited(0)) {
        let cancel = run_child(&cancel_argv(), START_TIMEOUT, OUTPUT_MAX);
        log.push_str(&format_call(&cancel_argv(), &cancel));
        notice(&format!("the GPU trace was not saved; see {LOG_REL_PATH}"));
        return TraceRecording { log, etl: None };
    }
    TraceRecording { log, etl: Some(etl) }
}

/// Where a trace too large for the archive is kept: the archive's path with `.etl` in place of
/// its extension.
#[must_use]
pub fn oversize_path(output: &Path) -> PathBuf {
    output.with_extension("etl")
}

/// Moves a trace larger than [`ETL_MAX`] out of the archive's way, to [`oversize_path`], and says
/// so in the log; the archive then has the log only.
pub fn keep_oversize(recording: &mut TraceRecording, output: &Path) {
    let Some(etl) = &recording.etl else { return };
    let Ok(size) = std::fs::metadata(etl).map(|meta| meta.len()) else { return };
    if size <= ETL_MAX.get() {
        return;
    }
    let kept = oversize_path(output);
    let outcome = if kept.exists() {
        format!("not kept: {} already exists", kept.display())
    } else {
        match std::fs::copy(etl, &kept) {
            Ok(_) => format!("kept as {}", kept.display()),
            Err(error) => format!("not kept: copying to {} failed: {error}", kept.display()),
        }
    };
    let _ = writeln!(
        recording.log,
        "the trace is {}, more than the {} the archive takes; {outcome}",
        Bytes(size).human(),
        ETL_MAX.human()
    );
    recording.etl = None;
}

/// The trace file as a bundle entry: the whole file, or why it is not there.
#[must_use]
pub fn etl_entry(etl: Option<&Path>) -> Produced {
    let entry = |status: Status, data: Vec<u8>, reason: String| Produced {
        rel_path: ETL_REL_PATH.to_owned(),
        status,
        data,
        reason,
        via: etl.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    let Some(path) = etl else {
        return entry(Status::Skipped, Vec::new(), format!("no trace file; see {LOG_REL_PATH}"));
    };
    let read = read_file_bounded(path, ETL_MAX, Keep::Head);
    match read.outcome {
        ReadOutcome::Read if read.truncated => {
            entry(Status::Failed, Vec::new(), format!("larger than {}", ETL_MAX.human()))
        }
        ReadOutcome::Read => entry(Status::Collected, read.data, String::new()),
        ReadOutcome::Missing => entry(Status::Failed, Vec::new(), "the trace file is gone".to_owned()),
        ReadOutcome::Denied | ReadOutcome::Failed => entry(Status::Failed, Vec::new(), read.error),
    }
}

/// The `--trace` rows: the log of the `wpr` calls, then the trace itself. Both need an elevated
/// prompt; `available` is the elevation check.
#[must_use]
pub fn sources(recording: &TraceRecording, available: fn() -> bool) -> Vec<Source> {
    let log = recording.log.clone();
    let etl = recording.etl.clone();
    let log_row = Source::builtin(
        LOG_REL_PATH,
        Box::new(move |_reader| {
            vec![Produced {
                rel_path: LOG_REL_PATH.to_owned(),
                status: Status::Collected,
                data: log.clone().into_bytes(),
                reason: String::new(),
                via: "wpr".to_owned(),
            }]
        }),
        Profile::Minimal,
        "the WPR calls of --trace, their output and how long the recording ran",
    );
    let etl_row = Source::builtin(
        ETL_REL_PATH,
        Box::new(move |_reader| vec![etl_entry(etl.as_deref())]),
        Profile::Minimal,
        "WPR GPU and light Video trace of --trace, for GPUView or Windows Performance Analyzer",
    )
    .binary()
    .cap(ETL_MAX)
    .timeout(ETL_READ_TIMEOUT);
    [log_row, etl_row]
        .into_iter()
        .map(|row| row.gate(Gate::Elevated).available(available).group(GROUP))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "trace_tests.rs"]
mod tests;
