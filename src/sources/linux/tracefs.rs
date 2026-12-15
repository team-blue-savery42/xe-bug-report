// SPDX-License-Identifier: MIT
//! Trace buffers that are already recording: tracefs read as it is, nothing written.
//!
//! A hang that someone is already tracing (a `trace-cmd` session, a script that enabled the `xe`
//! events) has its evidence in the ring buffer, and the buffer is lost when that tracing is
//! stopped or reset. This reads `tracing_on`, `current_tracer`, `buffer_size_kb` and `set_event` of
//! the top-level buffer and of each instance, and copies the `trace` file of those that record GPU
//! events or run a tracer. `trace_pipe` is never opened: reading it consumes the events.
//!
//! Opening `trace` stops the instance's recording until the file is closed only when its
//! `options/pause-on-trace` is set; the option is off by default, and the latency tracers set it
//! (Linux v7.4-rc7, `kernel/trace/trace.c`, `tracing_open` and `tracing_release`;
//! `kernel/trace/trace_irqsoff.c`).
//!
//! `--trace` records into the top-level buffer with `trace-cmd` and resets it before the collection
//! starts; that buffer is left alone then, since if the reset failed it still holds the events the
//! bundle already has.

use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::collect::sanitize_segment;
use crate::bundle::source::{Keep, Produced, Profile, ReadOutcome, ReadResult, Reader, Status};
use crate::procio::read_file_bounded;
use crate::units::Bytes;

use super::debugfs::{PROBE_MAX, collected, from_read, skipped};
use super::trace::{EVENT_SYSTEMS, TRACEFS_EVENT_DIRS};

/// The summary entry, and the name of the source row.
pub const SUMMARY_REL_PATH: &str = "tools/active-traces.txt";
/// The guard group of the tracefs reads: they take the tracing locks, which a busy tracer holds.
pub const GROUP: &str = "tracefs";
/// Time the source gets: it reads the `trace` file of each recording buffer.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(120);
/// Where the copy of a buffer's `trace` goes: this prefix, then the buffer's entry name.
const COPY_PREFIX: &str = "tools/active-trace-";
/// The entry name of the top-level buffer. Every instance has [`INSTANCE_PREFIX`] in front of its
/// own name, so no instance name can collide with it.
const TOP_NAME: &str = "top";
/// Put in front of an instance's name in its entry name.
const INSTANCE_PREFIX: &str = "instances-";
/// Most instances examined; the rest are counted in the summary.
const MAX_INSTANCES: usize = 64;
/// Size cap of `set_event`, which lists every enabled event.
const SET_EVENT_MAX: Bytes = Bytes::mib(1);
/// The tail of `trace` kept in the minimal and default profiles.
const TRACE_TAIL: Bytes = Bytes::mib(1);
/// The tail of `trace` kept in the full profile.
const TRACE_TAIL_FULL: Bytes = Bytes::mib(64);

/// The size cap of a copied `trace` file for `profile`; the newest events are kept.
#[must_use]
pub const fn trace_cap(profile: Profile) -> Bytes {
    match profile {
        Profile::Full => TRACE_TAIL_FULL,
        Profile::Minimal | Profile::Default => TRACE_TAIL,
    }
}

/// tracefs at its own mount point, then under debugfs (the parents of the `--trace` event
/// directories).
pub fn tracefs_roots() -> impl Iterator<Item = &'static Path> {
    TRACEFS_EVENT_DIRS.iter().filter_map(|dir| Path::new(dir).parent())
}

/// The text of a successful read, trimmed.
fn text(read: &ReadResult) -> Option<String> {
    (read.outcome == ReadOutcome::Read).then(|| String::from_utf8_lossy(&read.data).trim().to_owned())
}

/// The value of an attribute for the summary, or why there is none.
fn shown(read: &ReadResult) -> String {
    match read.outcome {
        ReadOutcome::Read => {
            text(read).filter(|value| !value.is_empty()).unwrap_or_else(|| "(empty)".to_owned())
        }
        ReadOutcome::Denied => "(denied)".to_owned(),
        ReadOutcome::Missing => "(absent)".to_owned(),
        ReadOutcome::Failed => "(error)".to_owned(),
    }
}

/// What one trace buffer (the top level or an instance) shows.
struct Buffer {
    /// `top`, or `instances/<name>`.
    label: String,
    /// The entry name of its copy, without the directory and extension.
    entry: String,
    dir: PathBuf,
    tracing_on: ReadResult,
    tracer: ReadResult,
    size: ReadResult,
    set_event: ReadResult,
    /// The enabled events, one `system:event` per line of `set_event`.
    events: Vec<String>,
}

impl Buffer {
    fn read(reader: &dyn Reader, label: String, entry: String, dir: PathBuf) -> Self {
        let attribute = |name: &str, max: Bytes| reader.read(&dir.join(name), max, Keep::Head);
        let set_event = attribute("set_event", SET_EVENT_MAX);
        let events = text(&set_event)
            .map(|list| {
                list.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
            })
            .unwrap_or_default();
        Self {
            tracing_on: attribute("tracing_on", PROBE_MAX),
            tracer: attribute("current_tracer", PROBE_MAX),
            size: attribute("buffer_size_kb", PROBE_MAX),
            set_event,
            events,
            label,
            entry,
            dir,
        }
    }

    /// Whether any attribute could be read.
    fn readable(&self) -> bool {
        [&self.tracing_on, &self.tracer, &self.size, &self.set_event]
            .iter()
            .any(|read| read.outcome == ReadOutcome::Read)
    }

    /// How many enabled events each of the [`EVENT_SYSTEMS`] has, those with none left out.
    fn gpu_events(&self) -> Vec<(&'static str, usize)> {
        let in_system = |event: &&String, system: &str| {
            event.strip_prefix(system).is_some_and(|rest| rest.starts_with(':'))
        };
        EVENT_SYSTEMS
            .iter()
            .map(|system| (*system, self.events.iter().filter(|event| in_system(event, system)).count()))
            .filter(|(_, count)| *count > 0)
            .collect()
    }

    /// Whether the buffer records GPU events or runs a tracer, which records everything.
    fn records(&self) -> bool {
        !self.gpu_events().is_empty() || text(&self.tracer).is_some_and(|tracer| tracer != "nop")
    }

    /// The summary line, with `note` on the copy when there is one.
    fn summary(&self, note: Option<&str>) -> String {
        let mut line = format!(
            "{}: tracing_on={} current_tracer={} buffer_size_kb={} events={}",
            self.label,
            shown(&self.tracing_on),
            shown(&self.tracer),
            shown(&self.size),
            self.events.len()
        );
        let gpu = self.gpu_events();
        if !gpu.is_empty() {
            let list: Vec<String> = gpu.iter().map(|(system, count)| format!("{system}:{count}")).collect();
            line.push_str(" gpu_events=");
            line.push_str(&list.join(","));
        }
        if let Some(note) = note {
            line.push(' ');
            line.push_str(note);
        }
        line
    }
}

/// The names of the instances of the tracefs at `root`, sorted.
fn instance_names(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root.join("instances")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

/// `base`, or `base-<n>` for the first n that is not in `taken`; the name is then taken.
fn unique(base: &str, taken: &mut Vec<String>) -> String {
    let mut name = base.to_owned();
    let mut n = 0_u32;
    while taken.contains(&name) {
        n += 1;
        name = format!("{base}-{n}");
    }
    taken.push(name.clone());
    name
}

/// What to copy and what to leave out.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Size cap of a copied `trace` file; the newest events are kept.
    pub cap: Bytes,
    /// Leave the top-level buffer alone: `--trace` used it, and its events are in the bundle.
    pub skip_top: bool,
}

/// The tail of the `trace` file at `path` as the artifact `rel_path`, from its first whole line.
///
/// Read here and not through the [`Reader`]: tracefs reports no size, so a tail read renders the
/// whole buffer, which takes longer than the Reader's per-read limit; the row's own timeout
/// bounds this.
fn copy_trace(rel_path: String, path: &Path, cap: Bytes) -> Option<Produced> {
    let mut read = read_file_bounded(path, cap, Keep::Tail);
    if read.truncated {
        // The tail starts inside a line.
        let start = read.data.iter().position(|&byte| byte == b'\n').map_or(read.data.len(), |at| at + 1);
        read.data.drain(..start);
    }
    let mut produced = from_read(rel_path, read)?;
    produced.via = path.to_string_lossy().into_owned();
    Some(produced)
}

/// The trace buffers that record GPU events or run a tracer, and a summary of all of them.
///
/// `roots` are the tracefs directories to try; the first that has `tracing_on` is used (an
/// unmounted tracefs leaves an empty mount point). When none has it and one cannot be entered, the
/// summary is skipped as needing root. Gives the summary ([`SUMMARY_REL_PATH`]) first,
/// then for each recording buffer the tail of its `trace` file as `tools/active-trace-top.txt` or
/// `tools/active-trace-instances-<name>.txt`.
#[must_use]
pub fn active_traces(reader: &dyn Reader, roots: &[&Path], limits: Limits) -> Vec<Produced> {
    let mut denied = false;
    let found = roots.iter().find(|root| match fs::metadata(root.join("tracing_on")) {
        Ok(_) => true,
        Err(err) => {
            denied |= err.kind() == ErrorKind::PermissionDenied;
            false
        }
    });
    let Some(root) = found else {
        // A tracefs mounted with mode 0700 cannot be looked into by other users.
        let reason = if denied { "needs root" } else { "tracefs is not mounted" };
        return vec![skipped(SUMMARY_REL_PATH, reason)];
    };
    let top = Buffer::read(reader, TOP_NAME.to_owned(), TOP_NAME.to_owned(), root.to_path_buf());
    if !top.readable() {
        let denied = [&top.tracing_on, &top.tracer, &top.size, &top.set_event]
            .iter()
            .any(|read| read.outcome == ReadOutcome::Denied);
        let reason = if denied { "needs root" } else { "tracefs cannot be read" };
        return vec![skipped(SUMMARY_REL_PATH, reason)];
    }
    let mut taken = Vec::new();
    let mut buffers = vec![top];
    // The listing runs inside the builtin's guarded thread, as in debugfs.rs.
    let names = instance_names(root);
    let not_examined = names.len().saturating_sub(MAX_INSTANCES);
    for name in names.into_iter().take(MAX_INSTANCES) {
        let entry = unique(&format!("{INSTANCE_PREFIX}{}", sanitize_segment(&name)), &mut taken);
        let label = format!("instances/{}", name.escape_default());
        buffers.push(Buffer::read(reader, label, entry, root.join("instances").join(&name)));
    }
    let mut copies = Vec::new();
    let mut lines = Vec::new();
    let mut recording = 0;
    for (index, buffer) in buffers.iter().enumerate() {
        if index == 0 && limits.skip_top {
            lines.push(format!("{}: skipped: used by --trace", buffer.label));
        } else if buffer.records() {
            recording += 1;
            let rel_path = format!("{COPY_PREFIX}{}.txt", buffer.entry);
            let note = match copy_trace(rel_path.clone(), &buffer.dir.join("trace"), limits.cap) {
                Some(produced) if matches!(produced.status, Status::Collected | Status::Truncated) => {
                    copies.push(produced);
                    format!("copy={rel_path}")
                }
                Some(produced) => {
                    let note = format!("not copied: {}", produced.reason);
                    copies.push(produced);
                    note
                }
                None => "not copied: no trace file".to_owned(),
            };
            lines.push(buffer.summary(Some(&note)));
        } else {
            lines.push(buffer.summary(None));
        }
    }
    let mut summary =
        format!("result: {} trace instances, {recording} recording GPU events\n", buffers.len());
    for line in lines {
        summary.push_str(&line);
        summary.push('\n');
    }
    if not_examined > 0 {
        let _ = writeln!(summary, "not examined: {not_examined} more instances");
    }
    let mut out = vec![collected(SUMMARY_REL_PATH, summary, root.to_string_lossy().into_owned())];
    out.extend(copies);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "tracefs_tests.rs"]
mod tests;
