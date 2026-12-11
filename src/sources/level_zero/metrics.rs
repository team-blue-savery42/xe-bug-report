// SPDX-License-Identifier: MIT
//! `tools/level-zero-metrics.txt`: whether Level Zero GPU metrics work, from the metric groups to
//! a metric streamer and a query pool.
//!
//! The metrics stack is the kernel's observation interface (OA), gated by
//! `/proc/sys/dev/xe/observation_paranoid` (`/proc/sys/dev/i915/perf_stream_paranoid` on i915),
//! Metrics Discovery (`libigdmd.so`) and the Metrics Library (`libigdml.so`), which the compute
//! runtime loads when a process starts with `ZET_ENABLE_METRICS=1`, and the runtime's `zet` API.
//! The child lists every metric group of each device, then activates one time-based group and
//! opens a metric streamer on it (reading what it collected in a short wait), and activates one
//! event-based group and creates a query pool and a query from it; each group is deactivated
//! afterwards. A failure names the call and its result: a permission error from the streamer is
//! the paranoid setting, no metric groups at all usually a missing Metrics Discovery. No work is
//! submitted to the GPU.
//!
//! The child runs with the runtime's metrics log switched on ([`METRICS_ENV`]); those lines are
//! kept in a section of their own. Like [`super::info`], whose line protocol it uses, it
//! runs in a child process killed with its process group at [`CHILD_DEADLINE`].

use std::fmt::Write as _;
use std::io::Write;
use std::time::Duration;

use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, run_child_with_env, self_executable_path};
use crate::sys::level_zero::metrics::{MetricGroup, SAMPLING_EVENT_BASED, SAMPLING_TIME_BASED};
use crate::sys::level_zero::{
    Context, Device, Driver, LOADER, LevelZero, ZE_INIT_FLAG_GPU_ONLY, ZE_RESULT_SUCCESS, ZeResult,
};
use crate::units::Bytes;

use super::info::{
    Emitter, Entry, InfoReport, LOADER_SECTION, describe_call, field, flag_names, format_body, format_log,
    parse_report, pci_address,
};
use super::{ChildEnd, child_end, collected, skipped};

/// The argument that makes the executable run the metrics child instead of a collection.
pub const CHILD_ARG: &str = "--level-zero-metrics-child";
/// How long the child may run before it is killed with its process group.
pub const CHILD_DEADLINE: Duration = Duration::from_secs(20);
/// Time the source gets: the child's deadline, the kill and reap, and starting it.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CHILD_DEADLINE.as_secs() + 10);
/// Largest child output kept, the runtime's log included.
const OUTPUT_MAX: Bytes = Bytes::kib(512);
/// Set in the child's environment: metrics on, and the runtime's metrics log at the debug level
/// (`PrintL0MetricLogs`: 1 errors, 3 warnings, 7 debug; a few KiB), which `NEOReadDebugKeys` makes
/// it read.
pub const METRICS_ENV: &[(&str, &str)] =
    &[("ZET_ENABLE_METRICS", "1"), ("NEOReadDebugKeys", "1"), ("PrintL0MetricLogs", "7")];
/// The sampling period of the streamer.
const STREAMER_PERIOD_NS: u32 = 1_000_000;
/// How long the streamer collects before it is read.
const STREAMER_WAIT: Duration = Duration::from_millis(200);
/// The group tried first where a device has it: the basic compute set every runtime offers.
const PREFERRED_GROUP: &str = "ComputeBasic";
/// The names of the `SAMPLING_*` bits.
const SAMPLING_TYPES: &[&str] = &["event-based", "time-based", "tracer-based"];
/// The observation settings: the xe one, then the i915 one.
pub const PARANOID_SYSCTLS: &[&str] =
    &["/proc/sys/dev/xe/observation_paranoid", "/proc/sys/dev/i915/perf_stream_paranoid"];
/// The suffixes of the two sections each device's checks write to.
const STREAMER_SUFFIX: &str = " streamer";
const QUERY_SUFFIX: &str = " query pool";

// ---- the child ----------------------------------------------------------------------------------

/// The metrics child: loads Level Zero, then checks every device of every driver, and writes the
/// protocol to `out`. Returns the exit code (0 whenever the protocol was written to the end).
pub fn child_main(out: &mut dyn Write) -> i32 {
    let mut emit = Emitter { out };
    match LevelZero::load() {
        Ok(ze) => check_all(&ze, &mut emit),
        Err(error) => emit.line(&format!("loader\terror\t{}", field(&error))),
    }
    emit.line("end");
    0
}

/// Everything after the loader loaded.
fn check_all(ze: &LevelZero, emit: &mut Emitter<'_>) {
    emit.line("loader\tok");
    if let Some(file) = ze.file() {
        emit.fact(LOADER_SECTION, "file", file);
    }
    let result = ze.init(ZE_INIT_FLAG_GPU_ONLY);
    emit.call(LOADER_SECTION, "zeInit(ZE_INIT_FLAG_GPU_ONLY)", result);
    if result != ZE_RESULT_SUCCESS {
        return;
    }
    let drivers = match ze.drivers() {
        Ok(drivers) => drivers,
        Err(code) => return emit.call(LOADER_SECTION, "zeDriverGet", code),
    };
    for (d, driver) in drivers.into_iter().enumerate() {
        match ze.devices(driver) {
            Ok(devices) => {
                for (n, device) in devices.into_iter().enumerate() {
                    check_device(ze, driver, device, &format!("device {d}.{n}"), emit);
                }
            }
            Err(code) => emit.call(&format!("driver {d}"), "zeDeviceGet", code),
        }
    }
}

/// The metric groups of one device, then the streamer and the query pool checks.
fn check_device(ze: &LevelZero, driver: Driver, device: Device, section: &str, emit: &mut Emitter<'_>) {
    emit.fact_or_call(section, "name", "zeDeviceGetProperties", ze.device_properties(device), |p| p.name);
    emit.fact_or_call(section, "PCI", "zeDevicePciGetPropertiesExt", ze.device_pci(device), |(a, _)| {
        pci_address(&a)
    });
    let groups = match ze.metric_groups(device) {
        Ok(groups) => groups,
        Err(code) => return emit.call(section, "zetMetricGroupGet", code),
    };
    emit.fact(section, "metric groups", &groups.len().to_string());
    for (i, group) in groups.iter().enumerate() {
        emit.fact(
            section,
            &format!("group {i}"),
            &group_text(&group.name, &group.description, group.sampling, group.domain, group.metric_count),
        );
    }
    if groups.is_empty() {
        return;
    }
    let context = match ze.create_context(driver) {
        Ok(context) => context,
        Err(code) => return emit.call(section, "zeContextCreate", code),
    };
    check_streamer(
        &context,
        device,
        pick(&groups, SAMPLING_TIME_BASED),
        &format!("{section}{STREAMER_SUFFIX}"),
        emit,
    );
    check_query_pool(
        &context,
        device,
        pick(&groups, SAMPLING_EVENT_BASED),
        &format!("{section}{QUERY_SUFFIX}"),
        emit,
    );
}

/// `<name> (<description>): <sampling types>, domain <n>, <count> metrics`, the description left
/// out when it only repeats the name.
#[must_use]
pub fn group_text(name: &str, description: &str, sampling: u32, domain: u32, metrics: u32) -> String {
    let described = if description.is_empty() || description == name {
        name.to_owned()
    } else {
        format!("{name} ({description})")
    };
    format!("{described}: {}, domain {domain}, {metrics} metrics", flag_names(sampling, SAMPLING_TYPES))
}

/// The index of the group to try for `sampling` among `(name, sampling bits)`: [`PREFERRED_GROUP`]
/// when it has that sampling type, else the first group that has it.
#[must_use]
pub fn pick_index(groups: &[(&str, u32)], sampling: u32) -> Option<usize> {
    let usable = |(_, bits): &(&str, u32)| bits & sampling != 0;
    groups
        .iter()
        .position(|group| usable(group) && group.0 == PREFERRED_GROUP)
        .or_else(|| groups.iter().position(usable))
}

/// [`pick_index`] of the device's groups.
fn pick(groups: &[MetricGroup], sampling: u32) -> Option<&MetricGroup> {
    let named: Vec<(&str, u32)> = groups.iter().map(|group| (group.name.as_str(), group.sampling)).collect();
    pick_index(&named, sampling).map(|i| &groups[i])
}

/// Activates `group` and runs `check` while it is active, then deactivates every group.
fn with_active(
    context: &Context<'_>,
    device: Device,
    group: &MetricGroup,
    section: &str,
    emit: &mut Emitter<'_>,
    check: impl FnOnce(&mut Emitter<'_>),
) {
    emit.fact(section, "group", &group.name);
    let result = context.activate_metric_groups(device, &[group]);
    emit.call(section, "zetContextActivateMetricGroups", result);
    if result != ZE_RESULT_SUCCESS {
        return;
    }
    check(emit);
    emit.call(section, "zetContextActivateMetricGroups(none)", context.activate_metric_groups(device, &[]));
}

/// Opens a metric streamer on a time-based group and reads what it collected in [`STREAMER_WAIT`].
fn check_streamer(
    context: &Context<'_>,
    device: Device,
    group: Option<&MetricGroup>,
    section: &str,
    emit: &mut Emitter<'_>,
) {
    let Some(group) = group else { return emit.fact(section, "group", "none is time-based") };
    with_active(context, device, group, section, emit, |emit| {
        match context.open_metric_streamer(device, group, STREAMER_PERIOD_NS) {
            Ok(streamer) => {
                emit.call(section, "zetMetricStreamerOpen", ZE_RESULT_SUCCESS);
                std::thread::sleep(STREAMER_WAIT);
                emit.fact_or_call(section, "data", "zetMetricStreamerReadData", streamer.read(), |bytes| {
                    format!(
                        "{} in {} ms at a {} us period",
                        Bytes(u64::try_from(bytes).unwrap_or(u64::MAX)).human(),
                        STREAMER_WAIT.as_millis(),
                        STREAMER_PERIOD_NS / 1000
                    )
                });
            }
            Err(code) => emit.call(section, "zetMetricStreamerOpen", code),
        }
    });
}

/// Creates a query pool of one query on an event-based group, and the query.
fn check_query_pool(
    context: &Context<'_>,
    device: Device,
    group: Option<&MetricGroup>,
    section: &str,
    emit: &mut Emitter<'_>,
) {
    let Some(group) = group else { return emit.fact(section, "group", "none is event-based") };
    with_active(context, device, group, section, emit, |emit| {
        match context.create_metric_query_pool(device, group, 1) {
            Ok(pool) => {
                emit.call(section, "zetMetricQueryPoolCreate", ZE_RESULT_SUCCESS);
                let query = pool.create_query(0);
                emit.call(
                    section,
                    "zetMetricQueryCreate",
                    query.as_ref().err().copied().unwrap_or(ZE_RESULT_SUCCESS),
                );
            }
            Err(code) => emit.call(section, "zetMetricQueryPoolCreate", code),
        }
    });
}

// ---- the parent ---------------------------------------------------------------------------------

/// The value of fact `wanted` in `entries`.
fn fact(entries: &[Entry], wanted: &str) -> Option<String> {
    entries.iter().find_map(|entry| match entry {
        Entry::Fact(key, value) if key == wanted => Some(value.clone()),
        Entry::Fact(..) | Entry::Call(..) => None,
    })
}

/// How a streamer or query pool check went: the first failed call, or `ok` (with the data read)
/// when every call succeeded, or why it did not run.
fn outcome(entries: Option<&[Entry]>) -> String {
    let Some(entries) = entries else { return "not checked".to_owned() };
    let calls: Vec<(&str, ZeResult)> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Call(function, code) => Some((function.as_str(), *code)),
            Entry::Fact(..) => None,
        })
        .collect();
    if let Some((function, code)) = calls.iter().find(|(_, code)| *code != ZE_RESULT_SUCCESS) {
        return format!("{function} returned {}", describe_call(*code));
    }
    if calls.is_empty() {
        return fact(entries, "group").unwrap_or_else(|| "not checked".to_owned());
    }
    fact(entries, "data").map_or_else(|| "ok".to_owned(), |data| format!("ok, {data}"))
}

/// Whether the streamer or the query pool of any device failed.
fn any_failed(report: &InfoReport) -> bool {
    report.sections.iter().any(|(name, entries)| {
        (name.ends_with(STREAMER_SUFFIX) || name.ends_with(QUERY_SUFFIX))
            && entries.iter().any(|entry| matches!(entry, Entry::Call(_, code) if *code != ZE_RESULT_SUCCESS))
    })
}

/// One `result:` line per device: its metric groups, the streamer and the query pool.
fn device_lines(report: &InfoReport) -> Vec<String> {
    let section =
        |name: &str| report.sections.iter().find(|(n, _)| n == name).map(|(_, entries)| entries.as_slice());
    let devices = report.sections.iter().filter(|(name, _)| {
        name.starts_with("device ") && !name.ends_with(STREAMER_SUFFIX) && !name.ends_with(QUERY_SUFFIX)
    });
    devices
        .map(|(name, entries)| {
            let groups = match (fact(entries, "metric groups"), report.call(name, "zetMetricGroupGet")) {
                (Some(count), _) if count == "0" => "no metric groups".to_owned(),
                (Some(count), _) => format!("{count} metric groups"),
                (None, Some(code)) => format!("zetMetricGroupGet returned {}", describe_call(code)),
                (None, None) => "metric groups not read".to_owned(),
            };
            let label = fact(entries, "PCI").unwrap_or_else(|| name.clone());
            format!(
                "{label}: {groups}; streamer: {}; query pool: {}",
                outcome(section(&format!("{name}{STREAMER_SUFFIX}"))),
                outcome(section(&format!("{name}{QUERY_SUFFIX}")))
            )
        })
        .collect()
}

/// Whether the runtime logged that it could not load Metrics Discovery.
fn metrics_discovery_missing(report: &InfoReport) -> bool {
    report.log.iter().any(|line| line.contains("cannot load libigdmd"))
}

/// The `result:` lines, without the prefix, with the hints that explain a failure.
fn summary(report: &InfoReport, access: &Access, end: &ChildEnd, deadline: Duration) -> Vec<String> {
    if let Some(Err(error)) = &report.loader {
        return vec![format!("loader not found: {LOADER}: {error}")];
    }
    let mut lines = Vec::new();
    for function in ["zeInit(ZE_INIT_FLAG_GPU_ONLY)", "zeDriverGet"] {
        if let Some(code) = report.call(LOADER_SECTION, function).filter(|code| *code != ZE_RESULT_SUCCESS) {
            lines.push(format!(
                "error: {function} returned {} with ZET_ENABLE_METRICS=1",
                describe_call(code)
            ));
        }
    }
    if lines.is_empty() {
        lines = device_lines(report);
    }
    let last = report.sections.last().map_or(LOADER_SECTION, |(name, _)| name.as_str());
    match end {
        ChildEnd::Killed => lines.push(format!("killed at the {} s deadline in {last}", deadline.as_secs())),
        ChildEnd::Ended(reason) => lines.push(format!("the child ended in {last}: {reason}")),
        ChildEnd::Finished if lines.is_empty() => lines.push("no devices".to_owned()),
        ChildEnd::Finished => {}
    }
    if metrics_discovery_missing(report) {
        lines.push(
            "hint: the runtime cannot load Metrics Discovery (libigdmd.so.1); without it metrics do not work, \
             and zeInit fails in every process that sets ZET_ENABLE_METRICS=1"
                .to_owned(),
        );
    }
    if access.restricted && any_failed(report) {
        lines.push(
            "hint: the observation setting is 1 and the collection did not run as root, so a streamer or query \
             pool error is expected (the runtime reports it as an unknown error or an invalid argument); \
             collect as root to check them"
                .to_owned(),
        );
    }
    lines
}

/// The observation settings and the user the collection ran as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// The `access:` line.
    pub line: String,
    /// A setting is 1 and the collection did not run as root: opening a streamer needs
    /// `CAP_PERFMON` or `CAP_SYS_ADMIN`.
    pub restricted: bool,
}

impl Access {
    /// On Linux: from each observation setting's path and value (None where it is absent) and
    /// whether the collection runs as root.
    #[must_use]
    pub fn new(settings: &[(&str, Option<String>)], root: bool) -> Self {
        let found: Vec<String> = settings
            .iter()
            .filter_map(|(path, value)| value.as_ref().map(|value| format!("{path} = {value}")))
            .collect();
        let shown =
            if found.is_empty() { "no observation setting found".to_owned() } else { found.join(", ") };
        let restricted = !root && settings.iter().any(|(_, value)| value.as_deref() == Some("1"));
        let user = if root { "as root" } else { "not as root" };
        Self { line: format!("access: {shown}; collected {user}"), restricted }
    }

    /// On Windows, where no observation setting exists: whether the collection ran elevated.
    #[must_use]
    pub fn elevation(elevated: bool) -> Self {
        let how = if elevated { "elevated" } else { "not elevated" };
        Self { line: format!("access: collected {how}"), restricted: false }
    }
}

/// The text of `tools/level-zero-metrics.txt`.
#[must_use]
pub fn format_report(
    report: &InfoReport,
    access: &Access,
    end: &ChildEnd,
    deadline: Duration,
    truncated: bool,
) -> String {
    let mut text = format!(
        "Level Zero metrics: the metric groups of each device, a metric streamer on a time-based group \
         and a query pool on an event-based one, each group deactivated afterwards; no work is submitted. \
         In a child process killed after {} s.\n\n{}\n",
        deadline.as_secs(),
        access.line
    );
    for line in summary(report, access, end, deadline) {
        let _ = writeln!(text, "result: {line}");
    }
    format_body(&mut text, report, end, deadline);
    format_log(&mut text, report, "runtime log", METRICS_ENV, truncated.then_some(OUTPUT_MAX));
    text
}

/// Runs `argv` as the metrics child with `deadline` and [`METRICS_ENV`], and turns what it printed
/// into the report.
#[must_use]
pub fn check_with(rel_path: &str, argv: &[String], access: &Access, deadline: Duration) -> Produced {
    let result = run_child_with_env(argv, METRICS_ENV, deadline, OUTPUT_MAX);
    if matches!(result.outcome, ChildOutcome::NotFound | ChildOutcome::SpawnFailed(_))
        && let ChildEnd::Ended(reason) = child_end(&result.outcome, false)
    {
        let mut out = skipped(rel_path, format!("the metrics child: {reason}"));
        out.status = Status::Failed;
        return out;
    }
    let report = parse_report(&String::from_utf8_lossy(&result.output));
    let end = child_end(&result.outcome, report.ended);
    collected(
        rel_path,
        format_report(&report, access, &end, deadline, result.truncated),
        format!("xe-bug-report {CHILD_ARG} ({LOADER})"),
    )
}

/// The `tools/level-zero-metrics.txt` source: runs this executable as the metrics child, with
/// `access` (see [`Access::new`] and [`Access::elevation`]) at the top of the report.
#[must_use]
pub fn level_zero_metrics(rel_path: &str, access: &Access) -> Vec<Produced> {
    let Some(executable) = self_executable_path() else {
        let mut out =
            skipped(rel_path, "cannot locate the xe-bug-report executable to run the metrics check");
        out.status = Status::Failed;
        return vec![out];
    };
    vec![check_with(
        rel_path,
        &[executable.to_string_lossy().into_owned(), CHILD_ARG.to_owned()],
        access,
        CHILD_DEADLINE,
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "metrics_tests.rs"]
mod tests;
