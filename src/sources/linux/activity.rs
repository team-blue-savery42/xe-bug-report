// SPDX-License-Identifier: MIT
//! `system/gpu-activity.txt`: what the GPUs were doing while the bundle was collected. Two samples
//! [`INTERVAL`] apart of each GT's actual and requested frequency, idle residency and throttle
//! reasons, and of each DRM client's engine time (`drm-engine-*` in nanoseconds, or `drm-cycles-*`
//! against `drm-total-cycles-*` on xe). A report then says whether the GPU was idle, busy, or
//! busy and throttled, and which process kept it busy.
//!
//! A GT that is not idle while no client used an engine is reported as held awake, with its idle
//! state (xe `gtidle/idle_status`) and, as root, the forcewake references the driver holds on it
//! (debugfs `info`): a leaked reference keeps the GT out of its idle state for good.
//!
//! A runtime-suspended device is idle by definition and is not read, so the sample does not wake
//! it. The client scan is [`super::drm_clients::scan`], run twice; without root it sees only the
//! caller's processes.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::bundle::source::{GpuDevice, Produced, ReadOutcome, Reader, Status};
use crate::pci::PciAddress;

use super::debugfs::{DebugfsLookup, PROBE_MAX, collected, find_debugfs_dir, read_head};
use super::drm_clients::{Client, scan};
use super::probes::{list_names, read_value};

/// Time between the two samples.
pub const INTERVAL: Duration = Duration::from_secs(2);
/// Time budget of one pass of the client scan.
const PASS_BUDGET: Duration = Duration::from_secs(3);
/// Time the source gets: two passes, the interval and the GT reads.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(20);
/// Idle residency at or above which a GT counts as idle, in percent.
const IDLE_PERCENT: u64 = 80;
/// Most clients listed in the details.
const CLIENTS_SHOWN: usize = 32;

/// The attribute files of one GT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GtFiles {
    /// `gt0` (i915) or `tile0/gt0` (xe).
    pub label: String,
    pub actual: PathBuf,
    pub requested: PathBuf,
    pub idle_ms: PathBuf,
    /// `gt-c0` or `gt-c6` (xe only).
    pub idle_status: Option<PathBuf>,
    pub throttle: PathBuf,
    /// `(name, file)` of each throttle reason, the name without its prefix (`pl1`, `thermal`).
    pub reasons: Vec<(String, PathBuf)>,
}

/// One reading of a GT.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GtSample {
    pub actual_mhz: Option<u64>,
    pub requested_mhz: Option<u64>,
    pub idle_ms: Option<u64>,
    pub idle_status: Option<String>,
    /// The throttle status word.
    pub throttle: Option<u64>,
    /// The reasons whose file reads 1.
    pub reasons: Vec<String>,
}

/// The throttle reason files in `dir` whose name starts with `prefix`, sorted.
fn reason_files(dir: &Path, prefix: &str) -> Vec<(String, PathBuf)> {
    list_names(dir)
        .into_iter()
        .filter_map(|name| {
            let reason = name.strip_prefix(prefix)?.to_owned();
            (reason != "status").then(|| (reason, dir.join(&name)))
        })
        .collect()
}

/// The GTs of the device at `device_dir`: `tile*/gt*` (xe) and `drm/card*/gt/gt*` (i915).
#[must_use]
pub fn gt_files(device_dir: &Path) -> Vec<GtFiles> {
    let mut out = Vec::new();
    for tile in list_names(device_dir).into_iter().filter(|n| n.starts_with("tile")) {
        for gt in list_names(&device_dir.join(&tile)).into_iter().filter(|n| n.starts_with("gt")) {
            let dir = device_dir.join(&tile).join(&gt);
            let freq = dir.join("freq0");
            if !freq.is_dir() {
                continue;
            }
            out.push(GtFiles {
                label: format!("{tile}/{gt}"),
                actual: freq.join("act_freq"),
                requested: freq.join("cur_freq"),
                idle_ms: dir.join("gtidle/idle_residency_ms"),
                idle_status: Some(dir.join("gtidle/idle_status")),
                throttle: freq.join("throttle/status"),
                reasons: reason_files(&freq.join("throttle"), "reason_"),
            });
        }
    }
    let drm = device_dir.join("drm");
    for card in list_names(&drm).into_iter().filter(|n| n.starts_with("card")) {
        let gts = drm.join(&card).join("gt");
        for gt in list_names(&gts).into_iter().filter(|n| n.starts_with("gt")) {
            let dir = gts.join(&gt);
            out.push(GtFiles {
                label: gt,
                actual: dir.join("rps_act_freq_mhz"),
                requested: dir.join("rps_cur_freq_mhz"),
                idle_ms: dir.join("rc6_residency_ms"),
                idle_status: None,
                throttle: dir.join("throttle_reason_status"),
                reasons: reason_files(&dir, "throttle_reason_"),
            });
        }
    }
    out
}

/// Reads one GT.
fn read_gt(reader: &dyn Reader, files: &GtFiles) -> GtSample {
    let number = |path: &Path| read_value(reader, path).and_then(|v| v.parse::<u64>().ok());
    GtSample {
        actual_mhz: number(&files.actual),
        requested_mhz: number(&files.requested),
        idle_ms: number(&files.idle_ms),
        idle_status: files.idle_status.as_deref().and_then(|path| read_value(reader, path)),
        throttle: number(&files.throttle),
        reasons: files
            .reasons
            .iter()
            .filter(|(_, path)| number(path) == Some(1))
            .map(|(name, _)| name.clone())
            .collect(),
    }
}

/// `idle`, `busy` or `busy and throttled (pl1)` with the numbers behind it, from two readings
/// `elapsed` apart.
#[must_use]
pub fn describe_gt(first: &GtSample, second: &GtSample, elapsed: Duration) -> String {
    let idle = idle_percent(first, second, elapsed);
    let mut reasons: Vec<&str> = first.reasons.iter().chain(&second.reasons).map(String::as_str).collect();
    reasons.sort_unstable();
    reasons.dedup();
    let throttled = !reasons.is_empty() || second.throttle.is_some_and(|s| s != 0);
    let state = match idle {
        Some(idle) if idle >= IDLE_PERCENT => "idle".to_owned(),
        Some(_) if throttled && reasons.is_empty() => "busy and throttled".to_owned(),
        Some(_) if throttled => format!("busy and throttled ({})", reasons.join(", ")),
        Some(_) => "busy".to_owned(),
        None => "idle residency unknown".to_owned(),
    };
    let mut text = state;
    if let Some(idle) = idle {
        let _ = write!(text, ": idle {idle}%");
    }
    let mhz = |v: Option<u64>| v.map_or_else(|| "?".to_owned(), |v| v.to_string());
    let _ = write!(text, ", {} MHz (requested {} MHz)", mhz(second.actual_mhz), mhz(second.requested_mhz));
    if throttled && idle.is_some_and(|idle| idle >= IDLE_PERCENT) {
        let _ = write!(
            text,
            ", throttle reasons set: {}",
            if reasons.is_empty() { "status only".to_owned() } else { reasons.join(", ") }
        );
    }
    text
}

/// The share of `elapsed` the GT spent idle between two readings, in percent.
#[must_use]
pub fn idle_percent(first: &GtSample, second: &GtSample, elapsed: Duration) -> Option<u64> {
    let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX).max(1);
    match (first.idle_ms, second.idle_ms) {
        (Some(a), Some(b)) => Some((b.saturating_sub(a) * 100 / millis).min(100)),
        _ => None,
    }
}

/// The forcewake references per GT in an xe debugfs `info` file: `(gt0, 18)` from `gt0 force wake 18`.
#[must_use]
pub fn forcewake_counts(info: &str) -> Vec<(String, u64)> {
    info.lines()
        .filter_map(|line| {
            let (gt, count) = line.trim().split_once(" force wake ")?;
            Some((gt.to_owned(), count.trim().parse().ok()?))
        })
        .collect()
}

/// The forcewake references of each GT of the device `bdf`, read from its debugfs `info`; empty
/// without root or on i915.
fn device_forcewake(reader: &dyn Reader, dri_root: &Path, bdf: PciAddress) -> Vec<(String, u64)> {
    let DebugfsLookup::Found(dir) = find_debugfs_dir(reader, dri_root, &bdf) else {
        return Vec::new();
    };
    let read = read_head(reader, &dir.join("info"), PROBE_MAX);
    if read.outcome != ReadOutcome::Read {
        return Vec::new();
    }
    forcewake_counts(&String::from_utf8_lossy(&read.data))
}

/// The result line for a GT that was not idle although no client used an engine: its idle state
/// and forcewake references when known. `all_seen` is false when other users' processes could not
/// be scanned.
#[must_use]
pub fn held_awake(label: &str, status: Option<&str>, forcewake: Option<u64>, all_seen: bool) -> String {
    let mut text = format!(
        "{label}: held awake: not idle, yet no client{} used an engine",
        if all_seen { "" } else { " this user can see" }
    );
    let mut known = Vec::new();
    if let Some(status) = status {
        known.push(format!("idle status {status}"));
    }
    if let Some(count) = forcewake.filter(|&count| count > 0) {
        known.push(format!("{count} forcewake references held"));
    }
    if !known.is_empty() {
        let _ = write!(text, " ({})", known.join(", "));
    }
    text
}

/// The number at the start of a `drm-*` value (`123 ns` is 123).
fn leading_number(value: &str) -> Option<u64> {
    value.split_whitespace().next()?.parse().ok()
}

/// The engine use of a client between two readings `elapsed` apart, in tenths of a percent per
/// engine class, busiest first. `drm-engine-<class>` is time in nanoseconds, divided by the
/// class's `drm-engine-capacity-<class>`; `drm-cycles-<class>` is set against
/// `drm-total-cycles-<class>`.
#[must_use]
pub fn engine_use(first: &Client, second: &Client, elapsed: Duration) -> Vec<(String, u64)> {
    let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX).max(1);
    let mut out = Vec::new();
    for line in &second.lines {
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        let delta = |key: &str, now: Option<u64>| {
            let before = first.value(key).and_then(leading_number)?;
            Some(now?.saturating_sub(before))
        };
        if let Some(class) = key.strip_prefix("drm-engine-").filter(|c| !c.starts_with("capacity-")) {
            let Some(busy) = delta(key, leading_number(value)) else { continue };
            let capacity = second
                .value(&format!("drm-engine-capacity-{class}"))
                .and_then(leading_number)
                .unwrap_or(1)
                .max(1);
            out.push((class.to_owned(), (busy.saturating_mul(1000) / nanos / capacity).min(1000)));
        } else if let Some(class) = key.strip_prefix("drm-cycles-") {
            let total_key = format!("drm-total-cycles-{class}");
            let (Some(busy), Some(total)) = (
                delta(key, leading_number(value)),
                delta(&total_key, second.value(&total_key).and_then(leading_number)),
            ) else {
                continue;
            };
            out.push((class.to_owned(), (busy.saturating_mul(1000) / total.max(1)).min(1000)));
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// `12.5%` from tenths of a percent.
fn percent(tenths: u64) -> String {
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// The same client in the second scan: same process and client id, else same descriptor.
fn same_client<'a>(client: &Client, later: &'a [Client]) -> Option<&'a Client> {
    later.iter().find(|other| {
        other.pid == client.pid
            && match (client.value("drm-client-id"), other.value("drm-client-id")) {
                (Some(a), Some(b)) => a == b,
                _ => other.fd == client.fd,
            }
    })
}

/// The clients that used an engine between the scans: `(line, busiest)` sorted by their busiest
/// engine.
fn busy_clients(first: &[Client], second: &[Client], elapsed: Duration) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = first
        .iter()
        .filter_map(|client| {
            let later = same_client(client, second)?;
            let engines: Vec<(String, u64)> =
                engine_use(client, later, elapsed).into_iter().filter(|(_, use_)| *use_ > 0).collect();
            let busiest = engines.first()?.1;
            let device = later.value("drm-pdev").unwrap_or("?");
            let used: Vec<String> =
                engines.iter().map(|(class, use_)| format!("{class} {}", percent(*use_))).collect();
            Some((format!("pid {} ({}) on {device}: {}", later.pid, later.comm, used.join(", ")), busiest))
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// The two readings of the GT `label`, for the details section.
fn gt_details(
    details: &mut String,
    label: &str,
    first: &GtSample,
    second: &GtSample,
    references: Option<u64>,
) {
    let _ = writeln!(details, "[{label}] first and second reading");
    let show = |v: Option<u64>| v.map_or_else(|| "?".to_owned(), |v| v.to_string());
    let _ =
        writeln!(details, "actual frequency: {} -> {} MHz", show(first.actual_mhz), show(second.actual_mhz));
    let _ = writeln!(
        details,
        "requested frequency: {} -> {} MHz",
        show(first.requested_mhz),
        show(second.requested_mhz)
    );
    let _ = writeln!(details, "idle residency: {} -> {} ms", show(first.idle_ms), show(second.idle_ms));
    if let (Some(a), Some(b)) = (&first.idle_status, &second.idle_status) {
        let _ = writeln!(details, "idle status: {a} -> {b}");
    }
    if let Some(count) = references {
        let _ = writeln!(details, "forcewake references (debugfs info): {count}");
    }
    let _ = writeln!(details, "throttle status: {} -> {}", show(first.throttle), show(second.throttle));
    let reasons = |s: &GtSample| if s.reasons.is_empty() { "none".to_owned() } else { s.reasons.join(", ") };
    let _ = writeln!(details, "throttle reasons: {} -> {}\n", reasons(first), reasons(second));
}

/// The `system/gpu-activity.txt` source over `devices`, scanning processes below `proc_root`.
#[must_use]
pub fn gpu_activity(
    reader: &dyn Reader,
    devices: &[GpuDevice],
    dri_root: &Path,
    proc_root: &Path,
    rel_path: &str,
) -> Vec<Produced> {
    let mut results = Vec::new();
    let mut details = String::new();
    let mut sampled: Vec<(String, GtFiles)> = Vec::new();
    let mut forcewake: Vec<(String, Vec<(String, u64)>)> = Vec::new();
    for device in devices {
        let dir = Path::new(&device.os_path);
        if read_value(reader, &dir.join("power/runtime_status")).as_deref() == Some("suspended") {
            results.push(format!("{}: runtime-suspended, so idle; not read", device.bdf));
            continue;
        }
        let gts = gt_files(dir);
        if gts.is_empty() {
            results.push(format!("{}: no GT frequency attributes", device.bdf));
        }
        sampled.extend(gts.into_iter().map(|gt| (device.bdf.to_string(), gt)));
        forcewake.push((device.bdf.to_string(), device_forcewake(reader, dri_root, device.bdf)));
    }
    let gt_start = Instant::now();
    let firsts: Vec<GtSample> = sampled.iter().map(|(_, gt)| read_gt(reader, gt)).collect();
    let scan_start = Instant::now();
    let before = scan(reader, proc_root, PASS_BUDGET);
    std::thread::sleep(INTERVAL.saturating_sub(gt_start.elapsed()));
    let gt_elapsed = gt_start.elapsed();
    let seconds: Vec<GtSample> = sampled.iter().map(|(_, gt)| read_gt(reader, gt)).collect();
    let scan_elapsed = scan_start.elapsed();
    let after = scan(reader, proc_root, PASS_BUDGET);
    let busy = busy_clients(&before.found, &after.found, scan_elapsed);
    let all_seen = before.denied == 0 && before.stopped.is_none() && after.stopped.is_none();
    let mut awake = Vec::new();
    for (((bdf, gt), first), second) in sampled.iter().zip(&firsts).zip(&seconds) {
        results.push(format!("{bdf} {}: {}", gt.label, describe_gt(first, second, gt_elapsed)));
        // xe names the GT in debugfs by its id, the last part of the label (`tile0/gt1` is `gt1`).
        let id = gt.label.rsplit('/').next().unwrap_or(&gt.label);
        let references = forcewake
            .iter()
            .find(|(device, _)| device == bdf)
            .and_then(|(_, counts)| counts.iter().find(|(name, _)| name == id))
            .map(|(_, count)| *count);
        if busy.is_empty() && idle_percent(first, second, gt_elapsed).is_some_and(|idle| idle < IDLE_PERCENT)
        {
            awake.push(held_awake(
                &format!("{bdf} {}", gt.label),
                second.idle_status.as_deref(),
                references,
                all_seen,
            ));
        }
        gt_details(&mut details, &format!("{bdf} {}", gt.label), first, second, references);
    }
    results.extend(awake);
    match busy.first() {
        Some((line, _)) => results.push(format!("busiest client: {line}")),
        None if before.found.is_empty() => results.push("no DRM client found".to_owned()),
        None => results.push("no DRM client used an engine".to_owned()),
    }
    let _ = writeln!(
        details,
        "[clients] engine use between the two scans, {} ms apart; {} clients, {} used an engine",
        scan_elapsed.as_millis(),
        after.found.len(),
        busy.len()
    );
    for (line, _) in busy.iter().take(CLIENTS_SHOWN) {
        let _ = writeln!(details, "{line}");
    }
    if before.denied > 0 {
        let _ = writeln!(
            details,
            "# {} other processes could not be listed (their descriptors need root)",
            before.denied
        );
    }
    if let Some(why) = before.stopped.or(after.stopped) {
        let _ = writeln!(details, "# {why}");
    }
    let mut text = format!(
        "GPU activity: two readings {} s apart of each GT's frequency, idle residency and throttle \
         reasons, and of each DRM client's engine time. A GT idle at least {IDLE_PERCENT}% of the time \
         counts as idle; one that is not, while no client used an engine, is held awake.\n\n",
        INTERVAL.as_secs()
    );
    for line in results {
        let _ = writeln!(text, "result: {line}");
    }
    text.push('\n');
    text.push_str(&details);
    let mut out = collected(rel_path, text, "sysfs GT attributes; /proc/*/fdinfo");
    if before.denied > 0 {
        out.status = Status::Truncated;
        "needs root".clone_into(&mut out.reason);
    }
    vec![out]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "activity_tests.rs"]
mod tests;
