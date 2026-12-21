// SPDX-License-Identifier: MIT
//! Drives the collector into the zip writer, then writes `timeline.txt`, `results.txt` and, last,
//! `manifest.json`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::archive::zip::{Compression, ZipWriter};
use crate::bundle::collect::{CollectOptions, collect, remove_outstanding_temp_dirs};
use crate::bundle::identity::{IDENTITY_LIMIT, resolve_identity};
use crate::bundle::manifest::{MANIFEST_INDENT, ManifestInput, XpuSmiInfo, json_text, manifest_json};
use crate::bundle::results::{CheckResults, RESULTS_NAME, gather, results_text};
use crate::bundle::source::{
    DeviceGate, GPU_STATES_PATH, Gate, GateState, Source, SourceOptions, Status, UndecidedGate,
};
use crate::bundle::timeline::{TIMELINE_NAME, Timeline};
use crate::error::Error;
use crate::guard::Guard;
use crate::redact;
use crate::timefmt;
use crate::units::Bytes;

/// The manifest entry; always the last one.
pub const MANIFEST_NAME: &str = "manifest.json";

/// How long after the deadline the backstop thread ends the process.
pub const BACKSTOP_GRACE: Duration = Duration::from_secs(60);

/// The process exit code of the backstop.
pub const BACKSTOP_EXIT_CODE: i32 = 124;

/// Time allowed for `xpu-smi -v` (its own limit is 10 s; starting it can block before that).
const XPU_SMI_VERSION_LIMIT: Duration = Duration::from_secs(13);
/// The result line when the GPU states could not be read in time.
const GPU_STATE_TIMED_OUT: &str = "GPU state: detection timed out";
/// The result line when the reading of the GPU states panicked.
const GPU_STATE_FAILED: &str = "GPU state: detection failed";
/// Time allowed for describing the OS.
const OS_DESCRIPTION_LIMIT: Duration = Duration::from_secs(5);
/// The text shown when `xpu-smi -v` gives no version line.
const UNKNOWN_VERSION: &str = "unknown";

/// The services of the OS the bundle is collected on. The caller supplies them (the binary passes
/// `sources::platform()`), so that the writer runs any table and the bundle does not depend on the
/// source tables.
#[derive(Debug, Clone, Copy)]
pub struct Platform {
    /// The source table for the options.
    pub table: fn(&SourceOptions) -> Vec<Source>,
    /// Reads the GPU states, given the options and `--ignore-gpu-state`; None when there is nothing
    /// to track. Runs under [`Platform::gate_limit`].
    pub device_gate: fn(&SourceOptions, bool) -> Option<Arc<dyn DeviceGate>>,
    /// How long [`Platform::device_gate`] may take.
    pub gate_limit: Duration,
    /// The kernel log's clock at the start of the collection, if the OS has one.
    pub kernel_log_stamp: fn() -> Option<Duration>,
    /// This machine's names; may ask the name service.
    pub identity: fn() -> redact::Context,
    /// This machine's names without any lookup; never blocks.
    pub identity_without_lookups: fn() -> redact::Context,
    /// One line naming the OS, for the manifest.
    pub os_description: fn() -> String,
    /// The version line `xpu-smi -v` prints, for the manifest.
    pub xpu_smi_version: fn(&Path) -> Option<String>,
}

/// What the user asked for.
#[derive(Debug, Clone)]
pub struct BundleRequest {
    /// The archive path.
    pub output: PathBuf,
    /// Profile, devices, samples, window, xpu-smi.
    pub options: SourceOptions,
    /// Which identifiers to redact.
    pub rules: redact::Rules,
    /// Collection deadline (`--timeout`); None disables it.
    pub deadline: Option<Instant>,
    /// `--ignore-gpu-state`: read every GPU even when the kernel log says it is failed or wedged.
    pub ignore_gpu_state: bool,
}

/// What happened to one source (or one builtin output).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Artifact {
    /// Entry name, or a directory ending in '/' for tree and {outdir} sources.
    pub rel_path: String,
    pub status: Status,
    /// Set when a denial made it Skipped or Truncated.
    pub gate: Gate,
    /// Why it is not Collected; our own text or OS error text.
    pub reason: String,
    /// The command or file that produced it.
    pub via: String,
    /// Exit code of the command, if one ran.
    pub exit: Option<i32>,
    /// Written to the archive, after the cap and redaction.
    pub bytes: Bytes,
    /// Tree and {outdir} sources: files written (1 otherwise).
    pub files: u32,
    /// Tree sources: files denied.
    pub denied: u32,
    /// Wall time of the whole source.
    pub elapsed: Duration,
}

/// The outcome of [`write_bundle`].
#[derive(Debug, Clone, Default)]
pub struct BundleResult {
    /// One per source, in order.
    pub artifacts: Vec<Artifact>,
    /// Size of the finished archive.
    pub archive_bytes: Bytes,
    /// How entries were stored.
    pub compression: Compression,
    /// The `result:` lines of the check files, in bundle order.
    pub results: Vec<CheckResults>,
}

/// The default archive name: "xe-bug-report-YYYYMMDDTHHMMSSZ.zip" in UTC.
pub fn default_bundle_name(now: SystemTime) -> String {
    format!("xe-bug-report-{}.zip", timefmt::utc_compact(now))
}

/// The in-progress file of an archive: `<output>.partial`.
pub fn partial_path(output: &Path) -> PathBuf {
    let mut name = output.as_os_str().to_os_string();
    name.push(".partial");
    PathBuf::from(name)
}

/// Collects every selected source into a zip at `request.output`.
///
/// The sources are `platform.table` for `request.options`, with the start of the collection
/// stamped on the options. The archive is only moved into place when it is
/// complete; any error, a panic or the backstop leaves nothing behind. A signal does: there is no
/// signal handler, so SIGTERM, SIGINT or SIGHUP end the process at once and leave
/// `<output>.partial` (and a command output directory in `$TMPDIR`) behind.
///
/// Unless `request.ignore_gpu_state` is set, the GPU states are read first and the sources that
/// would go through a failed or wedged GPU are skipped with the reason.
pub fn write_bundle(request: &BundleRequest, platform: &Platform) -> Result<BundleResult, Error> {
    // The detection may not take longer than the run has left.
    let limit = request.deadline.map_or(platform.gate_limit, |deadline| {
        platform.gate_limit.min(deadline.saturating_duration_since(Instant::now()))
    });
    let (gate, note) = detect_gate(request, limit, platform.device_gate);
    // The start is stamped on the options the table is built from, after the detection (which can
    // take seconds) and as late as the table allows: the row that reports what the run provoked
    // takes it through its closure. The name lookup of `write_archive` comes after it and is inside
    // the window.
    let mut options = request.options.clone();
    stamp_start(&mut options, platform);
    write_archive(request, platform, (platform.table)(&options).into(), gate, note)
}

/// Records now as the start of the collection: the wall clock and the kernel log's clock.
fn stamp_start(options: &mut SourceOptions, platform: &Platform) {
    options.started_realtime = SystemTime::now().duration_since(UNIX_EPOCH).ok();
    options.started_kmsg = (platform.kernel_log_stamp)();
}

/// Reads the GPU states with `detector` within `limit`. When it hangs or panics the gate blocks every
/// source that goes through a GPU, and the note says which: a hang is the likely reason, so looking
/// away would read the very GPU that caused it.
fn detect_gate(
    request: &BundleRequest,
    limit: Duration,
    detector: impl FnOnce(&SourceOptions, bool) -> Option<Arc<dyn DeviceGate>> + Send + 'static,
) -> (Option<Arc<dyn DeviceGate>>, Option<&'static str>) {
    let options = request.options.clone();
    let ignore = request.ignore_gpu_state;
    let guard = Guard::new(limit);
    // The detection reads the kernel log and the GPUs: a stuck read must cost this step, not the run.
    match guard.bounded("gpu-state", move || detector(&options, ignore)) {
        Some(gate) => (gate, None),
        None if guard.is_open("gpu-state") => {
            let why = format!("did not finish within {} s", limit.as_secs());
            (Some(Arc::new(UndecidedGate::new(why))), Some(GPU_STATE_TIMED_OUT))
        }
        None => (Some(Arc::new(UndecidedGate::new("failed"))), Some(GPU_STATE_FAILED)),
    }
}

/// [`write_bundle`] for an explicit source list (the tests use fake sources) instead of
/// `platform.table`, without a device gate.
///
/// `request.options.xpu_smi` is the xpu-smi executable to run (None: its sources are skipped) and
/// is recorded in the manifest with its version.
pub fn write_bundle_with(
    request: &BundleRequest,
    platform: &Platform,
    table: Arc<[Source]>,
) -> Result<BundleResult, Error> {
    write_archive(request, platform, table, None, None)
}

/// [`write_bundle_with`] with a device gate (the tests use a fake one).
pub fn write_bundle_with_gate(
    request: &BundleRequest,
    platform: &Platform,
    table: Arc<[Source]>,
    gate: Option<Arc<dyn DeviceGate>>,
) -> Result<BundleResult, Error> {
    write_archive(request, platform, table, gate, None)
}

/// Writes the archive. `gate_note` is a result line about the GPU states to put in `results.txt`.
fn write_archive(
    request: &BundleRequest,
    platform: &Platform,
    table: Arc<[Source]>,
    device_gate: Option<Arc<dyn DeviceGate>>,
    gate_note: Option<&str>,
) -> Result<BundleResult, Error> {
    let tracking = match (&device_gate, gate_note) {
        (_, Some(note)) => {
            let what = note.strip_prefix("GPU state: ").unwrap_or(note);
            GateState::Off(format!("not tracked: {what}; the sources that go through a GPU were skipped"))
        }
        (Some(gate), None) => GateState::Active(Arc::clone(gate)),
        (None, None) if request.ignore_gpu_state => {
            GateState::Off("not tracked: --ignore-gpu-state was given".to_owned())
        }
        (None, None) => GateState::Off("not tracked: no GPU state gate for this run".to_owned()),
    };
    request.options.gate.set(tracking);
    let zip = ZipWriter::create(&request.output)?;
    let started = SystemTime::now();
    let created = timefmt::utc_iso8601(started);

    // Without rules nothing is replaced, so the name lookup would be wasted time.
    let (identity, identity_partial) = if request.rules.any() {
        let resolved = resolve_identity(IDENTITY_LIMIT, platform.identity, platform.identity_without_lookups);
        (resolved.context, resolved.partial)
    } else {
        (redact::Context::default(), false)
    };

    let options = CollectOptions {
        rules: request.rules,
        identity: identity.clone(),
        xpu_smi: request.options.xpu_smi.clone(),
        deadline: request.deadline,
        device_gate,
    };
    let mut results = Vec::new();
    let addresses: Vec<String> = request.options.devices.iter().map(|d| d.bdf.to_string()).collect();
    let mut timeline = Timeline::new(&addresses);
    // The sink and the checkpoint both write to the archive, one at a time.
    let zip = RefCell::new(zip);
    let artifacts = {
        let mut sink = |name: &str, data: &[u8]| {
            gather(name, data, &mut results);
            timeline.observe(name, data);
            zip.borrow_mut().add(name, data, started)
        };
        collect(table, &options, &mut sink, &mut || zip.borrow_mut().sync())?
    };
    let mut zip = zip.into_inner();
    if let Some(note) = gate_note {
        results.push(CheckResults { path: GPU_STATES_PATH.to_owned(), lines: vec![note.to_owned()] });
    }
    let (timeline_text, timeline_result) = timeline.finish(started);
    zip.add(TIMELINE_NAME, timeline_text.as_bytes(), started)?;
    results.push(CheckResults { path: TIMELINE_NAME.to_owned(), lines: vec![timeline_result] });
    zip.add(RESULTS_NAME, results_text(&results).as_bytes(), started)?;

    let xpu_smi =
        request.options.xpu_smi.as_deref().map(|path| xpu_smi_info(path, request, platform, &identity));
    let os = Guard::new(OS_DESCRIPTION_LIMIT).bounded("os", platform.os_description).unwrap_or_default();
    let compression = if ZipWriter::deflate_available() { Compression::Deflate } else { Compression::Stored };
    let document = manifest_json(&ManifestInput {
        artifacts: &artifacts,
        request,
        created: &created,
        compression,
        identity: &identity,
        identity_partial,
        xpu_smi: xpu_smi.as_ref(),
        os: &os,
    });
    let mut manifest = json_text(&document, MANIFEST_INDENT);
    manifest.push('\n');
    zip.add(MANIFEST_NAME, manifest.as_bytes(), started)?;
    let archive_bytes = zip.finish()?;
    Ok(BundleResult { artifacts, archive_bytes, compression, results })
}

/// The xpu-smi path and version line for the manifest. The version goes through the redaction
/// rules as well, in case a build embeds a host name.
fn xpu_smi_info(
    path: &Path,
    request: &BundleRequest,
    platform: &Platform,
    identity: &redact::Context,
) -> XpuSmiInfo {
    let owned = path.to_path_buf();
    let version_of = platform.xpu_smi_version;
    let version = Guard::new(XPU_SMI_VERSION_LIMIT)
        .bounded("xpu-smi-version", move || version_of(&owned))
        .flatten()
        .map_or_else(
            || UNKNOWN_VERSION.to_owned(),
            |line| redact::redact_str(&line, &request.rules, identity),
        );
    XpuSmiInfo { path: path.to_path_buf(), version }
}

/// Starts a detached thread that calls `on_fire` once `grace` after `deadline` has passed, for the
/// case that the collection thread is stuck in code outside every guard. The caller's `on_fire`
/// ends the process (exit code [`BACKSTOP_EXIT_CODE`]); it is never called when the process ends
/// first. Returns `Ok(None)` when `deadline + grace` overflows (nothing to watch) and an error
/// only when the thread cannot be started.
pub fn spawn_backstop(
    deadline: Instant,
    grace: Duration,
    on_fire: impl FnOnce() + Send + 'static,
) -> std::io::Result<Option<JoinHandle<()>>> {
    let Some(fire_at) = deadline.checked_add(grace) else { return Ok(None) };
    let handle = std::thread::Builder::new().name("xe-backstop".to_owned()).spawn(move || {
        loop {
            let now = Instant::now();
            if now >= fire_at {
                break;
            }
            std::thread::sleep(fire_at - now);
        }
        on_fire();
    })?;
    Ok(Some(handle))
}

/// Removes `<output>.partial`, the archive in progress.
pub fn remove_partial(output: &Path) {
    let _ = std::fs::remove_file(partial_path(output));
}

/// Removes what a process that is about to `exit` would leave behind because `exit` skips
/// destructors: the command output directories in use (all of them, process-wide) and
/// `<output>.partial`.
pub fn remove_leftovers(output: &Path) {
    remove_outstanding_temp_dirs();
    remove_partial(output);
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "writer_tests.rs"]
mod tests;
