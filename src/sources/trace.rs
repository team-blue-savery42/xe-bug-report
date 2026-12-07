// SPDX-License-Identifier: MIT
//! `--trace`: a GPU event trace recorded while the problem is reproduced, before the collection.
//!
//! The recording is per OS: Windows Performance Recorder on Windows
//! ([`super::windows::trace`]), `trace-cmd` on Linux (`super::linux::trace`). Both record into a
//! private temporary directory and hand over a [`TraceRecording`]; this module writes the log, keeps
//! a trace too large for the archive next to it, and makes the two bundle rows.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::source::{Gate, Keep, Produced, Profile, ReadOutcome, Source, Status, TraceRecording};
use crate::procio::{ChildOutcome, ChildResult, read_file_bounded};
use crate::units::Bytes;

/// Largest trace taken into the archive; a larger one is kept next to it.
pub const FILE_MAX: Bytes = Bytes::mib(512);
/// The bundle entry with the recording tool's calls and their output.
pub const LOG_REL_PATH: &str = "tools/gpu-trace.txt";
/// Time the trace row gets to read the file.
const FILE_READ_TIMEOUT: Duration = Duration::from_secs(120);
/// The guard group of the trace rows.
const GROUP: &str = "trace";

/// One call of the recording tool for the log: the command line, how it ended and its output,
/// indented. `tool` names the program in the "not found" case.
#[must_use]
pub fn format_call(argv: &[String], result: &ChildResult, tool: &str) -> String {
    let end = match &result.outcome {
        ChildOutcome::Exited(0) => String::new(),
        ChildOutcome::Exited(code) => format!(" (exit code {code})"),
        ChildOutcome::TimedOut => " (did not finish in time; killed)".to_owned(),
        ChildOutcome::NotFound => format!(" ({tool} not found)"),
        ChildOutcome::SpawnFailed(error) => format!(" (could not start: {error})"),
    };
    let mut text = format!("{}:{end}\n", argv.join(" "));
    for line in String::from_utf8_lossy(&result.output).lines().filter(|line| !line.trim().is_empty()) {
        let _ = writeln!(text, "  {line}");
    }
    text
}

/// The line on how long the recording ran; `stopped_by` names what ended it early.
#[must_use]
pub fn format_duration(recorded: Duration, stopped_by: Option<&str>) -> String {
    let early = stopped_by.map(|how| format!(", stopped early with {how}")).unwrap_or_default();
    format!("recorded for {} s{early}\n", recorded.as_secs())
}

/// Where a trace too large for the archive is kept: the archive's path with `extension` in place
/// of its own.
#[must_use]
pub fn oversize_path(output: &Path, extension: &str) -> PathBuf {
    output.with_extension(extension)
}

/// Copies a trace larger than [`FILE_MAX`] to [`oversize_path`] and says so in the log; the
/// archive then has the log only.
pub fn keep_oversize(recording: &mut TraceRecording, output: &Path, extension: &str) {
    let Some(file) = &recording.file else { return };
    let Ok(size) = std::fs::metadata(file).map(|meta| meta.len()) else { return };
    if size <= FILE_MAX.get() {
        return;
    }
    let kept = oversize_path(output, extension);
    let outcome = if kept.exists() {
        format!("not kept: {} already exists", kept.display())
    } else {
        match std::fs::copy(file, &kept) {
            Ok(_) => format!("kept as {}", kept.display()),
            Err(error) => format!("not kept: copying to {} failed: {error}", kept.display()),
        }
    };
    let _ = writeln!(
        recording.log,
        "the trace is {}, more than the {} the archive takes; {outcome}",
        Bytes(size).human(),
        FILE_MAX.human()
    );
    recording.file = None;
}

/// The trace file as the bundle entry `rel_path`: the whole file, or why it is not there.
#[must_use]
pub fn file_entry(rel_path: &str, file: Option<&Path>) -> Produced {
    let entry = |status: Status, data: Vec<u8>, reason: String| Produced {
        rel_path: rel_path.to_owned(),
        status,
        data,
        reason,
        via: file.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    let Some(path) = file else {
        return entry(Status::Skipped, Vec::new(), format!("no trace file; see {LOG_REL_PATH}"));
    };
    let read = read_file_bounded(path, FILE_MAX, Keep::Head);
    match read.outcome {
        ReadOutcome::Read if read.truncated => {
            entry(Status::Failed, Vec::new(), format!("larger than {}", FILE_MAX.human()))
        }
        ReadOutcome::Read => entry(Status::Collected, read.data, String::new()),
        ReadOutcome::Missing => entry(Status::Failed, Vec::new(), "the trace file is gone".to_owned()),
        ReadOutcome::Denied | ReadOutcome::Failed => entry(Status::Failed, Vec::new(), read.error),
    }
}

/// The two `--trace` rows: [`LOG_REL_PATH`], then the trace itself as `file_rel_path`. Both need
/// `gate`; `available` checks it. The descriptions follow each OS's table style.
#[must_use]
pub fn sources(
    recording: &TraceRecording,
    (log_why, file_rel_path, file_why): (&'static str, &'static str, &'static str),
    gate: Gate,
    available: fn() -> bool,
) -> Vec<Source> {
    let log = recording.log.clone();
    let file = recording.file.clone();
    let log_row = Source::builtin(
        LOG_REL_PATH,
        Box::new(move |_reader| {
            vec![Produced {
                rel_path: LOG_REL_PATH.to_owned(),
                status: Status::Collected,
                data: log.clone().into_bytes(),
                reason: String::new(),
                via: "--trace".to_owned(),
            }]
        }),
        Profile::Minimal,
        log_why,
    );
    let file_row = Source::builtin(
        file_rel_path,
        Box::new(move |_reader| vec![file_entry(file_rel_path, file.as_deref())]),
        Profile::Minimal,
        file_why,
    )
    .binary()
    .cap(FILE_MAX)
    .timeout(FILE_READ_TIMEOUT);
    [log_row, file_row].into_iter().map(|row| row.gate(gate).available(available).group(GROUP)).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "trace_tests.rs"]
mod tests;
