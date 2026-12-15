// SPDX-License-Identifier: MIT
//! The device gate of a Linux run: the GPU states of [`super::gpu_state`] fed from the host.
//!
//! [`LinuxGate::detect_with`] reads each GPU's driver binding and the kernel log once, before any
//! source runs. [`DeviceGate::refresh`] then takes in what the kernel logged since, and re-checks
//! the PCI configuration space of the GPUs that are awake.
//!
//! Every read is bounded: files through a [`Reader`] behind a [`Guard`], the ring buffer without
//! blocking, `journalctl` with a time limit. A read of a GPU that does not answer is evidence
//! against that GPU, never a reason to look away: the gate fails closed.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::bundle::source::{
    DeviceGate, GateHandle, GateState, GpuDevice, Keep, Produced, Profile, ReadOutcome, ReadResult, Reader,
    Source, SourceOptions, Touch,
};
use crate::guard::Guard;
use crate::pci::PciAddress;
use crate::procio::{ChildOutcome, ChildResult, read_file_bounded, run_child};
use crate::units::Bytes;

use super::debugfs::{collected, skipped};
use super::gpu_state::{DeviceState, GpuState, Resets, config_space_dead, replay, replay_with, verdict};
use super::gpus::{PCI_DEVICES, gpus_from_os};
use super::kmsg::{JOURNAL_MAX_OUTPUT, JOURNAL_TIMEOUT, KMSG_PATH, KmsgStatus, read_kmsg};
use super::text::{link_target_name, parse_unsigned, trim, upstream_bridges};

/// The entry that reports the GPU states.
const STATES_PATH: &str = crate::sources::GPU_STATES_PATH;
/// The sysctl that turns a kernel `WARN` into a panic.
const PANIC_ON_WARN: &str = "/proc/sys/kernel/panic_on_warn";
/// Time one file read may take before the gate gives up on the files of that GPU.
const READ_LIMIT: Duration = Duration::from_secs(5);
/// Time the detection is given: the journal run, the two reads (power state, config space) of a GPU
/// that hangs, and a margin for the ring buffer and the rest.
pub const DETECTION_LIMIT: Duration =
    JOURNAL_TIMEOUT.saturating_add(READ_LIMIT.saturating_mul(2)).saturating_add(Duration::from_secs(5));
/// The error text of a read that did not return in time; see [`is_hang`].
const NO_ANSWER: &str = "no answer";
/// The start of the evidence that the journal output was cut.
const JOURNAL_CUT: &str = "kernel log cut to the newest";
/// The part of the PCI configuration space the check reads: the vendor and device ids.
const CONFIG_HEAD: Bytes = Bytes(4);
/// What a GPU that is awake reports in `power/runtime_status`.
const ACTIVE: &str = "active";
/// What the report says about itself, after the result line.
const REPORT_INTRO: &str = "The state of each GPU at the end of the collection, from the kernel log and, for \
                            a GPU that was awake, the first bytes of its PCI config space.";
/// The evidence kept per GPU when no kernel log could be read.
const LOG_UNREADABLE: &str = "kernel log not readable; state from driver binding and config space only";

/// Where the gate looks; the tests point it at fixture files.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The `/sys/bus/pci/devices` directory.
    pub pci_devices: PathBuf,
    /// The kernel ring buffer.
    pub kmsg: PathBuf,
    /// The `panic_on_warn` sysctl.
    pub panic_on_warn: PathBuf,
}

impl Paths {
    /// The real locations.
    #[must_use]
    pub fn system() -> Self {
        Self {
            pci_devices: PathBuf::from(PCI_DEVICES),
            kmsg: PathBuf::from(KMSG_PATH),
            panic_on_warn: PathBuf::from(PANIC_ON_WARN),
        }
    }
}

/// Whether a read ended because the file did not answer in time.
fn is_hang(read: &ReadResult) -> bool {
    read.outcome == ReadOutcome::Failed && read.error == NO_ANSWER
}

/// The guard group of a read: the GPU whose directory `path` is in, so that one GPU that hangs does
/// not hide the others.
fn group_of(path: &Path) -> String {
    path.components()
        .find_map(|part| PciAddress::parse(part.as_os_str().to_str()?))
        .map_or_else(|| "gpu-state".to_owned(), |bdf| format!("gpu-state:{bdf}"))
}

/// Reads files on a helper thread with a time limit. After one read of a GPU misses it, every
/// later read of that GPU fails at once instead of waiting for the same stuck device; the read then
/// reports [`NO_ANSWER`].
struct BoundedReader {
    guard: Guard,
}

impl BoundedReader {
    fn new() -> Self {
        Self { guard: Guard::new(READ_LIMIT) }
    }
}

impl Reader for BoundedReader {
    fn read(&self, path: &Path, max: Bytes, keep: Keep) -> ReadResult {
        let path = path.to_path_buf();
        let group = group_of(&path);
        self.guard.bounded(&group, move || read_file_bounded(&path, max, keep)).unwrap_or_else(|| {
            ReadResult { outcome: ReadOutcome::Failed, error: NO_ANSWER.to_owned(), ..ReadResult::default() }
        })
    }
}

/// One GPU as the gate tracks it.
#[derive(Debug)]
struct Tracked {
    state: DeviceState,
    bridges: Vec<PciAddress>,
    /// Its `/sys/bus/pci/devices/<bdf>` directory.
    dir: PathBuf,
}

impl Tracked {
    /// Whether the config space check can still tell something: the driver is ours and the GPU is
    /// not failed yet.
    fn wants_config_check(&self) -> bool {
        self.state.is_gpu_driver() && self.state.state != GpuState::Failed
    }
}

/// The `panic_on_warn` sysctl as far as it could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanicOnWarn {
    Off,
    On,
    /// Unreadable or not a number: assumed set, since a wedged GPU then costs the host.
    Unknown,
}

impl PanicOnWarn {
    /// Whether a kernel `WARN` is to be treated as a panic.
    const fn is_set(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Debug)]
struct Inner {
    gpus: Vec<Tracked>,
    panic_on_warn: PanicOnWarn,
    /// Where the next ring buffer read starts.
    next_stamp: Option<Duration>,
}

/// The [`DeviceGate`] of a Linux run.
pub struct LinuxGate {
    inner: Mutex<Inner>,
    reader: Arc<dyn Reader + Send>,
    kmsg: PathBuf,
    /// The GPUs `--device` selected; None when it was not given.
    targets: Option<Vec<PciAddress>>,
}

impl std::fmt::Debug for LinuxGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxGate").field("inner", &self.inner).finish_non_exhaustive()
    }
}

/// The time just after the last `[%5u.%06u]` stamp in `text`: where the next read starts.
fn stamp_after(text: &str) -> Option<Duration> {
    text.lines().rev().find_map(|line| {
        let (seconds, rest) = line.strip_prefix('[')?.split_once('.')?;
        let (micros, _) = rest.split_once(']')?;
        let seconds = parse_unsigned(trim(seconds), 10)?;
        let micros = parse_unsigned(micros, 10)?;
        Some(Duration::from_secs(seconds) + Duration::from_micros(micros + 1))
    })
}

/// The name of the driver bound to the device in `dir`.
fn bound_driver(dir: &Path) -> Option<String> {
    let target = fs::read_link(dir.join("driver")).ok()?;
    Some(link_target_name(&target.to_string_lossy()))
}

/// The journal of this boot, oldest line first, and whether it was cut to the newest part; None
/// when it could not be read.
fn journal_text(run: &dyn Fn() -> ChildResult) -> Option<(String, bool)> {
    let result = run();
    if result.outcome != ChildOutcome::Exited(0) {
        return None;
    }
    // The run lists the newest line first, so that the size cap keeps the newest part; the line the
    // cap cut through is the last one.
    let text = String::from_utf8_lossy(&result.output);
    let mut lines: Vec<&str> = text.lines().collect();
    if result.truncated {
        lines.pop();
    }
    lines.reverse();
    let mut ordered = lines.join("\n");
    ordered.push('\n');
    Some((ordered, result.truncated))
}

/// What `journalctl` is asked for: the kernel messages of this boot without time stamps, newest
/// first (see [`journal_text`]).
fn journal_run() -> ChildResult {
    let argv: Vec<String> =
        ["journalctl", "-k", "-b", "0", "-o", "cat", "-r", "--no-pager"].map(str::to_owned).into();
    run_child(&argv, JOURNAL_TIMEOUT, JOURNAL_MAX_OUTPUT)
}

/// The `panic_on_warn` sysctl. Read before anything of a GPU, so that a hang later still has it.
fn read_panic_on_warn(reader: &dyn Reader, path: &Path) -> PanicOnWarn {
    let read = reader.read(path, Bytes(16), Keep::Head);
    if read.outcome != ReadOutcome::Read {
        return PanicOnWarn::Unknown;
    }
    match parse_unsigned(trim(&String::from_utf8_lossy(&read.data)), 10) {
        Some(0) => PanicOnWarn::Off,
        Some(_) => PanicOnWarn::On,
        None => PanicOnWarn::Unknown,
    }
}

/// `Some(evidence)` when the GPU in `dir` is awake and its config space reads all ones, or when
/// either read did not answer in time (a GPU that hangs a read is not one to read on). A GPU that
/// is not `active` is never read further: the PCI core resumes a device for a config read, which
/// wakes it before its power state is recorded.
fn dead_config(reader: &dyn Reader, dir: &Path) -> Option<String> {
    let did_not_answer = |what: &str| format!("{what} did not answer within {} s", READ_LIMIT.as_secs());
    let status = reader.read(&dir.join("power/runtime_status"), Bytes(32), Keep::Head);
    if is_hang(&status) {
        return Some(did_not_answer("runtime_status"));
    }
    if status.outcome != ReadOutcome::Read || trim(&String::from_utf8_lossy(&status.data)) != ACTIVE {
        return None;
    }
    let config = reader.read(&dir.join("config"), CONFIG_HEAD, Keep::Head);
    if is_hang(&config) {
        return Some(did_not_answer("PCI config space"));
    }
    if config.outcome != ReadOutcome::Read {
        return None;
    }
    config_space_dead(&config.data)
}

impl LinuxGate {
    /// The gate of this host; `targets` are the GPUs `--device` selected (None without it), for the
    /// report.
    #[must_use]
    pub fn detect(targets: Option<Vec<PciAddress>>) -> Self {
        Self::detect_with(
            &gpus_from_os(),
            targets,
            &Paths::system(),
            Arc::new(BoundedReader::new()),
            &journal_run,
        )
    }

    /// [`LinuxGate::detect`] for given GPUs, locations, reader and journal runner.
    ///
    /// The GPU states start from the driver binding. The kernel log is the ring buffer, or the
    /// journal when the ring buffer is not readable; with neither, the GPUs are judged by their
    /// binding and config space alone. Without a GPU nothing but the sysctl is read.
    #[must_use]
    pub fn detect_with(
        gpus: &[GpuDevice],
        targets: Option<Vec<PciAddress>>,
        paths: &Paths,
        reader: Arc<dyn Reader + Send>,
        journal: &dyn Fn() -> ChildResult,
    ) -> Self {
        let panic_on_warn = read_panic_on_warn(&*reader, &paths.panic_on_warn);
        let mut tracked: Vec<Tracked> = gpus
            .iter()
            .map(|gpu| {
                let dir = paths.pci_devices.join(gpu.bdf.to_string());
                Tracked {
                    state: DeviceState::new(gpu.bdf, bound_driver(&dir)),
                    bridges: upstream_bridges(&gpu.os_path),
                    dir,
                }
            })
            .collect();
        let kmsg = paths.kmsg.clone();
        if tracked.is_empty() {
            // Nothing to judge: the log is not worth up to 20 s of journalctl.
            let inner = Inner { gpus: tracked, panic_on_warn, next_stamp: None };
            return Self { inner: Mutex::new(inner), reader, kmsg, targets };
        }
        let ring = read_kmsg(&paths.kmsg, None);
        let (text, next_stamp, cut) = if ring.status == KmsgStatus::Read {
            let next = stamp_after(&ring.text);
            (Some(ring.text), next, false)
        } else {
            match journal_text(journal) {
                Some((text, cut)) => (Some(text), None, cut),
                None => (None, None, false),
            }
        };
        for gpu in &mut tracked {
            match &text {
                Some(text) => replay(&mut gpu.state, &gpu.bridges, text),
                None => gpu.state.evidence.push(LOG_UNREADABLE.to_owned()),
            }
            if cut {
                let size = JOURNAL_MAX_OUTPUT.get() / Bytes::mib(1).get();
                gpu.state.evidence.push(format!("{JOURNAL_CUT} {size} MiB"));
            }
        }
        for gpu in tracked.iter_mut().filter(|gpu| gpu.wants_config_check()) {
            if let Some(evidence) = dead_config(&*reader, &gpu.dir) {
                gpu.state.mark_failed(&evidence);
            }
        }
        Self { inner: Mutex::new(Inner { gpus: tracked, panic_on_warn, next_stamp }), reader, kmsg, targets }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The states as they are now, in BDF order.
    #[must_use]
    pub fn states(&self) -> Vec<DeviceState> {
        self.lock().gpus.iter().map(|gpu| gpu.state.clone()).collect()
    }
}

impl DeviceGate for LinuxGate {
    fn refresh(&self) {
        // The reads happen outside the lock: one that hangs must not stop the verdicts.
        let (since, checks): (_, Vec<(usize, PathBuf)>) = {
            let inner = self.lock();
            let checks = inner
                .gpus
                .iter()
                .enumerate()
                .filter(|(_, gpu)| gpu.wants_config_check())
                .map(|(index, gpu)| (index, gpu.dir.clone()))
                .collect();
            (inner.next_stamp, checks)
        };
        let ring = read_kmsg(&self.kmsg, since);
        let dead: Vec<(usize, String)> = checks
            .into_iter()
            .filter_map(|(index, dir)| Some((index, dead_config(&*self.reader, &dir)?)))
            .collect();
        let mut inner = self.lock();
        if ring.status == KmsgStatus::Read {
            // A GPU can get worse during a run but not better: the lines that end a failure are
            // not applied.
            for gpu in &mut inner.gpus {
                replay_with(&mut gpu.state, &gpu.bridges, &ring.text, Resets::Ignore);
            }
            if let Some(stamp) = stamp_after(&ring.text) {
                inner.next_stamp = Some(stamp);
            }
        }
        for (index, evidence) in dead {
            if let Some(gpu) = inner.gpus.get_mut(index) {
                gpu.state.mark_failed(&evidence);
            }
        }
    }

    fn verdict(&self, touch: Touch) -> Option<String> {
        let inner = self.lock();
        let states: Vec<DeviceState> = inner.gpus.iter().map(|gpu| gpu.state.clone()).collect();
        verdict(&states, inner.panic_on_warn.is_set(), touch)
    }

    fn report(&self) -> Option<String> {
        self.refresh();
        Some(render_report(&self.lock(), self.targets.as_deref()))
    }
}

/// The text of `system/gpu-states.txt`.
///
/// A GPU under another driver (a passthrough host) is counted but never listed as a problem: it
/// is not the kernel drivers' to judge.
fn render_report(inner: &Inner, targets: Option<&[PciAddress]>) -> String {
    let count = |state: GpuState| inner.gpus.iter().filter(|gpu| gpu.state.state == state).count();
    let mut text = format!(
        "result: {} {}: {} ok, {} wedged, {} failed, {} without driver",
        inner.gpus.len(),
        if inner.gpus.len() == 1 { "GPU" } else { "GPUs" },
        count(GpuState::Ok),
        count(GpuState::Wedged),
        count(GpuState::Failed),
        count(GpuState::NoDriver),
    );
    let other = count(GpuState::OtherDriver);
    if other > 0 {
        let _ = write!(text, ", {other} other driver");
    }
    let bad: Vec<String> = inner
        .gpus
        .iter()
        .filter(|gpu| !matches!(gpu.state.state, GpuState::Ok | GpuState::OtherDriver))
        .map(|gpu| format!("{} {}", gpu.state.bdf, gpu.state.state))
        .collect();
    if !bad.is_empty() {
        let _ = write!(text, "; not ok: {}", bad.join(", "));
    }
    let _ = write!(text, "\n\n{REPORT_INTRO}\n");
    for gpu in &inner.gpus {
        let state = &gpu.state;
        let _ = write!(
            text,
            "\nGPU {}\n  driver: {}\n  state: {}\n",
            state.bdf,
            state.driver.as_deref().unwrap_or("none"),
            state.state,
        );
        if let Some(targets) = targets {
            let _ = writeln!(
                text,
                "  selected by --device: {}",
                if targets.contains(&state.bdf) { "yes" } else { "no" }
            );
        }
        for line in &state.evidence {
            let _ = writeln!(text, "  evidence: {line}");
        }
    }
    let setting = match inner.panic_on_warn {
        PanicOnWarn::Off => "0",
        PanicOnWarn::On => "1",
        PanicOnWarn::Unknown => "unknown, treated as 1",
    };
    let _ = write!(text, "\npanic_on_warn: {setting}\n");
    text
}

/// The row `system/gpu-states.txt`: the GPU states at the end of the run, as the gate of the run
/// has them. It is skipped when the run did not track them.
///
/// It reads the gate through `options.gate`, which the writer fills after the table is built.
#[must_use]
pub fn states_source(options: &SourceOptions) -> Source {
    let handle: GateHandle = options.gate.clone();
    Source::builtin(
        STATES_PATH,
        Box::new(move |_| states_output(&handle)),
        Profile::Minimal,
        "The state of each GPU as the kernel log and PCI config space show it, at the end of the run.",
    )
}

/// The artifacts of the states row for the gate in `handle`.
fn states_output(handle: &GateHandle) -> Vec<Produced> {
    match handle.get() {
        Some(GateState::Active(gate)) => match gate.report() {
            Some(text) => vec![collected(STATES_PATH, text, "kernel log, /sys/bus/pci/devices")],
            None => vec![skipped(STATES_PATH, "not tracked: the gate keeps no report")],
        },
        Some(GateState::Off(reason)) => vec![skipped(STATES_PATH, reason.clone())],
        None => vec![skipped(STATES_PATH, "not tracked: the GPU states were not read")],
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "gate_tests.rs"]
mod tests;
