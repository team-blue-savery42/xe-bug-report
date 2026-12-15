// SPDX-License-Identifier: MIT
//! The kernel events of each GPU over the last days, from the journal.
//!
//! The kernel tags every message printed for a device with `SUBSYSTEM=pci` and `DEVICE=+pci:<bdf>`
//! (`dev_printk_emit`, Linux v7.4-rc7 drivers/base/core.c), and journald stores that as
//! `_KERNEL_DEVICE`. The `drm_*` and `xe_*` print helpers of the GPU drivers print through
//! `dev_printk` for the PCI device, so one `journalctl` run with a `_KERNEL_DEVICE` match per GPU
//! and per bridge above it (matches of one field are alternatives) returns the history of the GPUs
//! across reboots without reading the whole journal. The `Initialized xe` line is printed with
//! `printk` and no device, so a second run finds those lines by their text.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crate::bundle::source::{Gate, GpuDevice, Produced, Profile, Status};
use crate::pci::PciAddress;
use crate::procio::{ChildOutcome, ChildResult, run_child};
use crate::timefmt::{from_epoch, utc_iso8601_millis};
use crate::units::Bytes;

use super::debugfs::{collected, needs_text, skipped};
use super::kmsg::{JOURNAL_WINDOW_TIMEOUT, journal_skip_reason};
use super::text::{JournalVerdict, classify_journal, journal_message, journal_micros, upstream_bridges};

/// The archive path of the history.
pub const HISTORY_PATH: &str = "kernel/gpu-history.txt";
/// The history reaches back at least this many days.
pub const MIN_DAYS: u64 = 30;
/// The history reaches back at most this many days, so that a huge `--since` does not make
/// `journalctl` reject the time.
pub const MAX_DAYS: u64 = 3650;
/// The time of the whole row.
const ROW_TIMEOUT: Duration = JOURNAL_WINDOW_TIMEOUT;
/// What a child can run past its time limit before `run_child` has it killed and reaped.
const OVERRUN: Duration = Duration::from_secs(3);
/// Time kept for parsing and writing the output, so that the guard does not abandon a row whose
/// runs finished.
const PARSE_ALLOWANCE: Duration = Duration::from_secs(5);
/// Wall-clock limit of the run that looks for driver loads.
const LOADS_TIMEOUT: Duration = Duration::from_secs(20);
/// The least time worth starting the run that looks for driver loads with.
const LOADS_MIN: Duration = Duration::from_secs(5);
/// Wall-clock limit of the run of the device matches.
const QUERY_TIMEOUT: Duration =
    Duration::from_secs(ROW_TIMEOUT.as_secs() - LOADS_TIMEOUT.as_secs() - PARSE_ALLOWANCE.as_secs());
/// The most read from the run of the device matches: a record is about 350 bytes of JSON, so
/// this holds some 90 000 of them, far more than the messages of a few devices over a month.
const QUERY_MAX: Bytes = Bytes::mib(32);
/// The most read from the run that looks for driver loads: one short line per boot.
const LOADS_MAX: Bytes = Bytes::mib(16);
/// Events of one GPU closer together than this belong to one episode.
const EPISODE_GAP_US: u64 = 60_000_000;
/// The most episodes listed (the newest).
const EPISODES_SHOWN: usize = 200;
/// The most flags named in the result line.
const FLAGS_SHOWN: usize = 10;
/// The most matched lines kept in the default and minimal profiles.
const MATCHED_MAX: Bytes = Bytes::mib(1);
/// The most matched lines kept in the full profile.
const MATCHED_MAX_FULL: Bytes = Bytes::mib(8);

/// What a kernel message says happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    PageFault,
    CatError,
    JobTimeout,
    EngineReset,
    GpuReset,
    Coredump,
    Wedged,
    PciRecovery,
    GucFailure,
    DriverLoad,
}

impl Kind {
    /// Every kind, in table column order.
    pub const ALL: [Self; 10] = [
        Self::PageFault,
        Self::CatError,
        Self::JobTimeout,
        Self::EngineReset,
        Self::GpuReset,
        Self::Coredump,
        Self::Wedged,
        Self::PciRecovery,
        Self::GucFailure,
        Self::DriverLoad,
    ];

    /// The column header and the name in the matched lines.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::PageFault => "page-fault",
            Self::CatError => "cat-error",
            Self::JobTimeout => "job-timeout",
            Self::EngineReset => "engine-reset",
            Self::GpuReset => "gpu-reset",
            Self::Coredump => "coredump",
            Self::Wedged => "wedged",
            Self::PciRecovery => "pci-recovery",
            Self::GucFailure => "guc-failure",
            Self::DriverLoad => "driver-load",
        }
    }

    /// The kinds that end a job or the GPU's work.
    const fn is_error(self) -> bool {
        matches!(self, Self::JobTimeout | Self::EngineReset | Self::GpuReset | Self::GucFailure)
    }

    /// The kinds that report a fault of the GPU's own memory accesses.
    const fn is_fault(self) -> bool {
        matches!(self, Self::PageFault | Self::CatError)
    }
}

/// The message texts of each kind, lowercase: a message is of the kind when it holds all the
/// needles of one alternative. Each text is from Linux v7.4-rc7 (see the unit tests).
const RULES: &[(Kind, &[&[&str]])] = &[
    (Kind::Wedged, &[&["device wedged"], &["declared wedged"]]),
    (
        Kind::PciRecovery,
        &[
            &["device recovery successful"],
            &["device recovery failed"],
            &["can't recover"],
            &["subordinate device reset failed"],
            &["pci error: "],
            &["cannot re-enable pci device after reset"],
        ],
    ),
    (Kind::JobTimeout, &[&["timedout job:"], &["gpu hang: ecode"]]),
    (Kind::CatError, &[&["memory cat error"]]),
    (Kind::PageFault, &[&["unsuccessful response"]]),
    // i915 prints "[drm] Resetting rcs'0 for <reason>" (the engine name has a quote) and
    // "[drm] GT0: Resetting chip for <reason>".
    (
        Kind::EngineReset,
        &[
            &["engine reset:"],
            &["[drm] resetting rcs'"],
            &["[drm] resetting bcs'"],
            &["[drm] resetting vcs'"],
            &["[drm] resetting vecs'"],
            &["[drm] resetting ccs'"],
            &["context reset due to gpu hang"],
        ],
    ),
    (Kind::GpuReset, &[&[": resetting chip for "]]),
    (Kind::Coredump, &[&["device coredump has been created"], &["gpu error state saved"]]),
    (
        Kind::GucFailure,
        &[
            &["load failed: status"],
            &["guc reset timed out"],
            &["firmware signature verification failed"],
            &["timed out wait for g2h"],
            &["g2h channel broken"],
            &["ctb receive failed"],
            &["guc initialization failed"],
            &["guc init failed"],
        ],
    ),
    (Kind::DriverLoad, &[&["initialized xe "], &["initialized i915 "]]),
];

/// The kind of a kernel message.
#[must_use]
pub fn classify(message: &str) -> Option<Kind> {
    let lower = message.to_ascii_lowercase();
    RULES
        .iter()
        .find(|(_, any)| any.iter().any(|all| all.iter().all(|needle| lower.contains(needle))))
        .map(|&(kind, _)| kind)
}

/// The number of a `SIGID=<n>` token of a message.
#[must_use]
pub fn sigid(message: &str) -> Option<u32> {
    let (_, rest) = message.split_once("SIGID=")?;
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// The days the history reaches back: [`MIN_DAYS`], or the `--since` window rounded up to days
/// when it is longer, at most [`MAX_DAYS`].
#[must_use]
pub fn window_days(since: Option<Duration>) -> u64 {
    since.map_or(MIN_DAYS, |window| window.as_secs().div_ceil(24 * 3600).clamp(MIN_DAYS, MAX_DAYS))
}

/// The `journalctl` arguments for the messages printed for the GPUs and the bridges above them.
#[must_use]
pub fn history_argv(devices: &[GpuDevice], days: u64) -> Vec<String> {
    let mut argv = vec!["journalctl".to_owned(), format!("--since=-{days}d")];
    argv.extend(
        ["--no-pager", "-q", "--reverse", "-o", "json", "--output-fields=MESSAGE,_BOOT_ID,_KERNEL_DEVICE"]
            .map(str::to_owned),
    );
    let mut seen = BTreeSet::new();
    for device in devices {
        let chain = std::iter::once(device.bdf).chain(upstream_bridges(&device.os_path));
        for address in chain {
            if seen.insert(address) {
                argv.push(format!("_KERNEL_DEVICE=+pci:{address}"));
            }
        }
    }
    argv
}

/// The `journalctl` arguments for the driver load lines, which carry no device.
#[must_use]
pub fn loads_argv(days: u64) -> Vec<String> {
    let mut argv = vec!["journalctl".to_owned(), "_TRANSPORT=kernel".to_owned(), format!("--since=-{days}d")];
    argv.extend(
        [
            "--no-pager",
            "-q",
            "-o",
            "json",
            "--output-fields=MESSAGE,_BOOT_ID",
            "--grep=Initialized (xe|i915) ",
        ]
        .map(str::to_owned),
    );
    argv
}

/// One journal entry, reduced to what the history needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// `__REALTIME_TIMESTAMP`, microseconds since the epoch.
    pub time_us: u64,
    pub boot: String,
    /// The PCI device of `_KERNEL_DEVICE`.
    pub device: Option<PciAddress>,
    pub message: String,
}

/// The events among the entries of `journalctl -o json` output, in the order of the output;
/// lines that are not entries are skipped. Only the entries with a kind or a SIGID are kept, and
/// the boots of every entry go into `boots`.
pub fn parse_events(output: &[u8], devices: &[GpuDevice], boots: &mut BTreeSet<String>) -> Vec<Event> {
    let mut events = Vec::new();
    for line in String::from_utf8_lossy(output).lines().filter(|line| line.starts_with('{')) {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let Some(time_us) = journal_micros(&entry, "__REALTIME_TIMESTAMP") else { continue };
        let boot = entry.get("_BOOT_ID").and_then(|b| b.as_str()).unwrap_or_default();
        if !boot.is_empty() && !boots.contains(boot) {
            boots.insert(boot.to_owned());
        }
        let device = entry
            .get("_KERNEL_DEVICE")
            .and_then(|d| d.as_str())
            .and_then(|d| d.strip_prefix("+pci:"))
            .and_then(PciAddress::parse);
        let record = Record { time_us, boot: boot.to_owned(), device, message: journal_message(&entry) };
        events.extend(event_from(record, devices));
    }
    events
}

/// A record that says something about a GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub time_us: u64,
    pub boot: String,
    /// The device that printed it: a GPU or a bridge above it.
    pub device: PciAddress,
    /// The GPUs it is attributed to: the device itself, or the GPUs below the bridge.
    pub gpus: Vec<PciAddress>,
    pub kind: Option<Kind>,
    pub sigid: Option<u32>,
    pub message: String,
}

/// The PCI address a driver load line names: `Initialized xe 1.1.0 for 0000:03:00.0 on minor 0`.
fn load_address(message: &str) -> Option<PciAddress> {
    message.split_whitespace().find_map(PciAddress::parse)
}

/// The selected GPUs that `address` is, or is a bridge above.
fn gpus_at(devices: &[GpuDevice], address: PciAddress) -> Vec<PciAddress> {
    devices
        .iter()
        .filter(|d| d.bdf == address || upstream_bridges(&d.os_path).contains(&address))
        .map(|d| d.bdf)
        .collect()
}

/// The event of a record: one with a kind or a SIGID, attributed to the selected GPUs.
fn event_from(record: Record, devices: &[GpuDevice]) -> Option<Event> {
    let kind = classify(&record.message);
    let sigid = sigid(&record.message);
    if kind.is_none() && sigid.is_none() {
        return None;
    }
    let device = record
        .device
        .or_else(|| if kind == Some(Kind::DriverLoad) { load_address(&record.message) } else { None })?;
    let gpus = gpus_at(devices, device);
    (!gpus.is_empty()).then_some(Event {
        time_us: record.time_us,
        boot: record.boot,
        device,
        gpus,
        kind,
        sigid,
        message: record.message,
    })
}

/// `events` in time order, without the repeats of one line.
#[must_use]
pub fn ordered(mut events: Vec<Event>) -> Vec<Event> {
    events.sort_by(|a, b| (a.time_us, &a.message).cmp(&(b.time_us, &b.message)));
    events.dedup_by(|a, b| a.time_us == b.time_us && a.device == b.device && a.message == b.message);
    events
}

/// A run of events of one GPU, each less than [`EPISODE_GAP_US`] after the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode<'a> {
    pub gpu: PciAddress,
    pub events: Vec<&'a Event>,
}

impl Episode<'_> {
    /// An error with no page fault or CAT error at or before it in the episode.
    fn unexplained_error(&self) -> bool {
        let mut faulted = false;
        for kind in self.events.iter().filter_map(|e| e.kind) {
            faulted |= kind.is_fault();
            if kind.is_error() && !faulted {
                return true;
            }
        }
        false
    }

    /// Worth listing: more than one event, or an event that ends a job or the GPU's work.
    fn notable(&self) -> bool {
        self.events.len() > 1
            || self.events.iter().any(|e| e.kind.is_some_and(|k| k.is_error() || k == Kind::Wedged))
    }

    /// When the first event happened, microseconds since the epoch.
    fn start_us(&self) -> u64 {
        self.events.first().map_or(0, |e| e.time_us)
    }
}

/// The episodes of every GPU, oldest first within a GPU. Driver loads do not take part.
#[must_use]
pub fn episodes(events: &[Event]) -> Vec<Episode<'_>> {
    let mut per_gpu: BTreeMap<PciAddress, Vec<&Event>> = BTreeMap::new();
    for event in events.iter().filter(|e| e.kind.is_some_and(|k| k != Kind::DriverLoad)) {
        for &gpu in &event.gpus {
            per_gpu.entry(gpu).or_default().push(event);
        }
    }
    let mut out = Vec::new();
    for (gpu, list) in per_gpu {
        let mut current: Vec<&Event> = Vec::new();
        for event in list {
            if current.last().is_some_and(|last| event.time_us - last.time_us >= EPISODE_GAP_US) {
                out.push(Episode { gpu, events: std::mem::take(&mut current) });
            }
            current.push(event);
        }
        if !current.is_empty() {
            out.push(Episode { gpu, events: current });
        }
    }
    out
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of a microsecond timestamp.
fn stamp(time_us: u64) -> String {
    utc_iso8601_millis(from_epoch(Duration::from_micros(time_us)))
}

/// `YYYY-MM-DD` of a microsecond timestamp.
fn day(time_us: u64) -> String {
    stamp(time_us).chars().take(10).collect()
}

/// A thing worth the reader's first look: `<bdf> <what> <date>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flag {
    pub gpu: PciAddress,
    pub date: String,
    pub what: &'static str,
}

impl std::fmt::Display for Flag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.gpu, self.what, self.date)
    }
}

/// The flags: wedged, PCI error recovery, and an error episode without a page fault or CAT error
/// before it.
#[must_use]
pub fn flags(events: &[Event], episodes: &[Episode<'_>]) -> BTreeSet<Flag> {
    let mut out = BTreeSet::new();
    for event in events {
        let what = match event.kind {
            Some(Kind::Wedged) => "wedged",
            Some(Kind::PciRecovery) => "pci-recovery",
            _ => continue,
        };
        out.extend(event.gpus.iter().map(|&gpu| Flag { gpu, date: day(event.time_us), what }));
    }
    for episode in episodes.iter().filter(|e| e.unexplained_error()) {
        out.insert(Flag { gpu: episode.gpu, date: day(episode.start_us()), what: "error-without-fault" });
    }
    out
}

/// The counts of one day, by kind in the order of [`Kind::ALL`].
type DayCounts = [u32; Kind::ALL.len()];

/// The counts by GPU, UTC day and kind.
fn day_counts(events: &[Event]) -> BTreeMap<(PciAddress, String), DayCounts> {
    let mut counts: BTreeMap<(PciAddress, String), DayCounts> = BTreeMap::new();
    for event in events {
        let Some(column) = Kind::ALL.iter().position(|&k| Some(k) == event.kind) else { continue };
        for &gpu in &event.gpus {
            counts.entry((gpu, day(event.time_us))).or_default()[column] += 1;
        }
    }
    counts
}

/// The count table of every GPU, and under it the SIGID counts.
fn counts_text(events: &[Event]) -> String {
    let counts = day_counts(events);
    let mut sigids: BTreeMap<PciAddress, BTreeMap<u32, u32>> = BTreeMap::new();
    for event in events {
        if let Some(id) = event.sigid {
            for &gpu in &event.gpus {
                *sigids.entry(gpu).or_default().entry(id).or_default() += 1;
            }
        }
    }
    let gpus: BTreeSet<PciAddress> =
        counts.keys().map(|(gpu, _)| *gpu).chain(sigids.keys().copied()).collect();
    let mut text = String::new();
    for gpu in gpus {
        let _ = writeln!(text, "{gpu}");
        let rows: Vec<_> = counts.iter().filter(|((g, _), _)| *g == gpu).collect();
        if !rows.is_empty() {
            let _ = write!(text, "  {:10}", "day");
            for kind in Kind::ALL {
                let _ = write!(text, "  {}", kind.label());
            }
            text.push('\n');
        }
        for ((_, date), row) in rows {
            let _ = write!(text, "  {date}");
            for (kind, count) in Kind::ALL.iter().zip(row) {
                let width = kind.label().len();
                let cell = if *count == 0 { "-".to_owned() } else { count.to_string() };
                let _ = write!(text, "  {cell:>width$}");
            }
            text.push('\n');
        }
        if let Some(ids) = sigids.get(&gpu) {
            let list: Vec<String> = ids.iter().map(|(id, n)| format!("{id} x{n}")).collect();
            let _ =
                writeln!(text, "  SIGID counts (the numbers as the driver prints them): {}", list.join(", "));
        }
    }
    text
}

/// The episodes, the newest [`EPISODES_SHOWN`] of them.
fn episodes_text(episodes: &[Episode<'_>]) -> String {
    let mut listed: Vec<&Episode<'_>> = episodes.iter().filter(|e| e.notable()).collect();
    listed.sort_by_key(|e| e.start_us());
    let skip = listed.len().saturating_sub(EPISODES_SHOWN);
    let mut text = String::new();
    if skip > 0 {
        let _ = writeln!(text, "({skip} older episodes not listed)");
    }
    for episode in listed.into_iter().skip(skip) {
        let end = episode.events.last().map_or(0, |e| e.time_us);
        let kinds: Vec<String> = Kind::ALL
            .iter()
            .filter_map(|&kind| {
                let n = episode.events.iter().filter(|e| e.kind == Some(kind)).count();
                (n > 0).then(|| format!("{} x{n}", kind.label()))
            })
            .collect();
        let _ = writeln!(
            text,
            "{} {} for {} s, {} events: {}{}",
            episode.gpu,
            stamp(episode.start_us()),
            (end - episode.start_us()) / 1_000_000,
            episode.events.len(),
            kinds.join(", "),
            if episode.unexplained_error() {
                "; error without a page fault or CAT error before it"
            } else {
                ""
            },
        );
    }
    if text.is_empty() {
        text.push_str("(none)\n");
    }
    text
}

/// The matched lines that fit `cap`, the newest kept, and how many older ones were left out.
fn matched_lines(events: &[Event], cap: Bytes) -> (String, usize) {
    let lines: Vec<String> = events
        .iter()
        .map(|e| {
            let message =
                e.message.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" | ");
            let boot: String = e.boot.chars().take(8).collect();
            format!(
                "{} {} {} boot {boot} {message}\n",
                stamp(e.time_us),
                e.device,
                e.kind.map_or("sigid", Kind::label)
            )
        })
        .collect();
    let mut used = 0u64;
    let mut start = lines.len();
    for (index, line) in lines.iter().enumerate().rev() {
        used = used.saturating_add(line.len() as u64);
        if used > cap.get() {
            break;
        }
        start = index;
    }
    (lines[start..].concat(), start)
}

/// The text of `kernel/gpu-history.txt` for the time-ordered `events` of `boots` boots; `note` is
/// a line about what could not be collected.
#[must_use]
pub fn history_text(
    days: u64,
    events: &[Event],
    boots: usize,
    note: Option<&str>,
    matched_cap: Bytes,
) -> String {
    let count = events.iter().filter(|e| e.kind.is_some()).count();
    let gpus: BTreeSet<PciAddress> =
        events.iter().filter(|e| e.kind.is_some()).flat_map(|e| e.gpus.iter().copied()).collect();
    let episodes = episodes(events);
    let flags: Vec<String> = flags(events, &episodes).iter().map(ToString::to_string).collect();
    let flagged = match flags.len() {
        0 => "none".to_owned(),
        n if n > FLAGS_SHOWN => format!("{}; and {} more", flags[..FLAGS_SHOWN].join("; "), n - FLAGS_SHOWN),
        _ => flags.join("; "),
    };
    let mut text = format!(
        "Kernel events of each GPU over the last {days} days, from the journal: the messages printed for the \
         GPU and for the bridges above it, across reboots. Counts are by UTC day.\n\n\
         result: {count} events on {} GPUs over {boots} boots in {days} days; flagged: {flagged}\n\n",
        gpus.len(),
    );
    if let Some(note) = note {
        let _ = writeln!(text, "{note}\n");
    }
    text.push_str("Events per GPU and UTC day\n");
    let counts = counts_text(events);
    text.push_str(if counts.is_empty() { "(none)\n" } else { &counts });
    let _ = write!(
        text,
        "\nEpisodes: events of one GPU less than {} s apart, driver loads left out\n{}",
        EPISODE_GAP_US / 1_000_000,
        episodes_text(&episodes)
    );
    let (lines, omitted) = matched_lines(events, matched_cap);
    text.push_str("\nMatched lines: time, device, kind, boot, message\n");
    if omitted > 0 {
        let _ = writeln!(text, "({omitted} older lines not shown)");
    }
    text.push_str(if lines.is_empty() { "(none)\n" } else { &lines });
    text
}

/// What became of the run that looks for driver loads.
#[derive(Debug, Clone)]
pub enum Loads {
    /// It ran, within this time limit.
    Run(ChildResult, Duration),
    /// It was not started, for this reason.
    Skipped(String),
}

/// The most characters of a `journalctl` message quoted.
const MESSAGE_SHOWN: usize = 120;

impl Loads {
    /// The line that says the driver loads are missing, None when the run answered.
    fn note(&self) -> Option<String> {
        let (run, timeout) = match self {
            Self::Skipped(why) => return Some(format!("Driver loads were not collected: {why}.")),
            Self::Run(run, timeout) => (run, *timeout),
        };
        let ChildOutcome::Exited(code) = run.outcome else {
            return Some(format!(
                "Driver loads were not collected: {}.",
                journal_skip_reason(&run.outcome, timeout)
            ));
        };
        let output = String::from_utf8_lossy(&run.output);
        let message = output.trim();
        // journalctl exits 1 for a search that matches nothing, with no output.
        if code == 0 || message.starts_with('{') || (code == 1 && message.is_empty()) {
            return None;
        }
        let first = message
            .lines()
            .next()
            .filter(|l| !l.is_empty())
            .map_or_else(|| format!("exit code {code}"), |l| l.chars().take(MESSAGE_SHOWN).collect());
        Some(format!("Driver loads were not collected: journalctl could not search ({first})."))
    }
}

/// The time the run that looks for driver loads may take after `elapsed` of the row's time, None
/// when too little is left to start it.
#[must_use]
pub fn loads_budget(elapsed: Duration) -> Option<Duration> {
    let left = ROW_TIMEOUT.checked_sub(elapsed + OVERRUN + PARSE_ALLOWANCE)?;
    (left >= LOADS_MIN).then(|| left.min(LOADS_TIMEOUT))
}

/// Why the first run gave no answer: its own message when `journalctl` rejected the arguments,
/// the kernel log gate when the caller may not read the journal.
fn unusable_reason(output: &str) -> String {
    let message = output.trim();
    let lower = message.to_ascii_lowercase();
    let denied = message.is_empty()
        || ["not seeing messages from", "permission denied", "operation not permitted"]
            .iter()
            .any(|marker| lower.contains(marker));
    if denied {
        return needs_text(Gate::KernelLog);
    }
    let first: String = message.lines().next().unwrap_or_default().chars().take(MESSAGE_SHOWN).collect();
    format!("journalctl failed: {first}")
}

/// The artifact for a finished run of the device matches, and of the driver load search.
#[must_use]
pub fn history_with(
    rel_path: &str,
    devices: &[GpuDevice],
    days: u64,
    first: &ChildResult,
    loads: Option<&Loads>,
    matched_cap: Bytes,
) -> Vec<Produced> {
    let ChildOutcome::Exited(code) = first.outcome else {
        return vec![skipped(rel_path, journal_skip_reason(&first.outcome, QUERY_TIMEOUT))];
    };
    let output = String::from_utf8_lossy(&first.output);
    let mut boots = BTreeSet::new();
    let mut events = match classify_journal(code, &output) {
        JournalVerdict::Ok => parse_events(&first.output, devices, &mut boots),
        JournalVerdict::NoEntries => Vec::new(),
        JournalVerdict::NoPersistentJournal => return vec![skipped(rel_path, "no persistent journal")],
        JournalVerdict::Unusable => return vec![skipped(rel_path, unusable_reason(&output))],
    };
    if let Some(Loads::Run(run, _)) = loads {
        events.extend(parse_events(&run.output, devices, &mut boots));
    }
    let note = loads.and_then(Loads::note);
    let text = history_text(days, &ordered(events), boots.len(), note.as_deref(), matched_cap);
    let mut out = collected(rel_path, text, history_argv(devices, days).join(" "));
    if first.truncated {
        out.status = Status::Truncated;
        out.reason = format!(
            "larger than the size cap: the newest {} MiB of journal output only",
            QUERY_MAX.get() / (1024 * 1024)
        );
    }
    vec![out]
}

/// The history of `devices` over [`window_days`] of the journal.
#[must_use]
pub fn gpu_history(
    rel_path: &str,
    devices: &[GpuDevice],
    since: Option<Duration>,
    profile: Profile,
) -> Vec<Produced> {
    if devices.is_empty() {
        return vec![skipped(rel_path, "no GPU found")];
    }
    let started = Instant::now();
    let days = window_days(since);
    let first = run_child(&history_argv(devices, days), QUERY_TIMEOUT, QUERY_MAX);
    let loads = matches!(first.outcome, ChildOutcome::Exited(_)).then(|| {
        loads_budget(started.elapsed()).map_or_else(
            || Loads::Skipped("too little of the row's time was left".to_owned()),
            |budget| Loads::Run(run_child(&loads_argv(days), budget, LOADS_MAX), budget),
        )
    });
    let cap = if profile == Profile::Full { MATCHED_MAX_FULL } else { MATCHED_MAX };
    history_with(rel_path, devices, days, &first, loads.as_ref(), cap)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "history_tests.rs"]
mod tests;
