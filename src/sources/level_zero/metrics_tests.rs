// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/level_zero_metrics.rs`. No GPU: the protocol is given as
//! text, as the child printed it on a B70 workstation and an i915 laptop, and the child is a shell
//! script.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::time::Instant;

use super::*;
use crate::bundle::source::Status;
use crate::procio::ChildOutcome;
use crate::sources::level_zero::child_end;
use crate::sources::level_zero::info::parse_report;

const LOG_MD_LOADED: &str =
    "L0Metrics[D][@fn:loadMetricsDiscovery,ln:132]: loaded libigdmd.so.1 exported functions\n";

/// The B70 as root: everything opens.
const B70_ROOT: &str = "loader\tok\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tdevice 0.0\tname\tIntel(R) Arc(TM) Pro B70 Graphics\n\
fact\tdevice 0.0\tPCI\t0000:2d:00.0\n\
fact\tdevice 0.0\tmetric groups\t25\n\
fact\tdevice 0.0\tgroup 2\tComputeBasic: time-based, domain 3, 69 metrics\n\
fact\tdevice 0.0 streamer\tgroup\tComputeBasic\n\
call\tdevice 0.0 streamer\tzetContextActivateMetricGroups\t0\n\
call\tdevice 0.0 streamer\tzetMetricStreamerOpen\t0\n\
fact\tdevice 0.0 streamer\tdata\t131.6 KiB in 200 ms at a 1000 us period\n\
call\tdevice 0.0 streamer\tzetContextActivateMetricGroups(none)\t0\n\
fact\tdevice 0.0 query pool\tgroup\tComputeBasic\n\
call\tdevice 0.0 query pool\tzetContextActivateMetricGroups\t0\n\
call\tdevice 0.0 query pool\tzetMetricQueryPoolCreate\t0\n\
call\tdevice 0.0 query pool\tzetMetricQueryCreate\t0\n\
call\tdevice 0.0 query pool\tzetContextActivateMetricGroups(none)\t0\n\
end\n";

/// The B70 as a user with `observation_paranoid` = 1.
const B70_USER: &str = "loader\tok\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tdevice 0.0\tPCI\t0000:2d:00.0\n\
L0Metrics[E][@fn:startMeasurement,ln:58]: Failed to open EU stall stream\n\
fact\tdevice 0.0\tmetric groups\t24\n\
fact\tdevice 0.0 streamer\tgroup\tComputeBasic\n\
call\tdevice 0.0 streamer\tzetContextActivateMetricGroups\t0\n\
call\tdevice 0.0 streamer\tzetMetricStreamerOpen\t2147483646\n\
call\tdevice 0.0 streamer\tzetContextActivateMetricGroups(none)\t0\n\
fact\tdevice 0.0 query pool\tgroup\tComputeBasic\n\
call\tdevice 0.0 query pool\tzetContextActivateMetricGroups\t0\n\
call\tdevice 0.0 query pool\tzetMetricQueryPoolCreate\t2013265924\n\
call\tdevice 0.0 query pool\tzetContextActivateMetricGroups(none)\t0\n\
end\n";

/// An i915 laptop without Metrics Discovery.
const LAPTOP: &str = "loader\tok\n\
L0Metrics[E][@fn:loadMetricsDiscovery,ln:130]: cannot load libigdmd.so.1 exported functions\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t1879179264\n\
end\n";

fn access(root: bool) -> Access {
    Access::new(&[(PARANOID_SYSCTLS[0], Some("1".to_owned())), (PARANOID_SYSCTLS[1], None)], root)
}

fn report_text(output: &str, access: &Access, outcome: &ChildOutcome) -> String {
    let report = parse_report(output);
    format_report(&report, access, &child_end(outcome, report.ended), CHILD_DEADLINE, false)
}

fn results(text: &str) -> Vec<&str> {
    text.lines().filter_map(|line| line.strip_prefix("result: ")).collect()
}

#[test]
fn the_basic_compute_group_is_tried_first() {
    let groups = [
        ("RenderBasic", SAMPLING_TIME_BASED),
        ("ComputeBasic", SAMPLING_EVENT_BASED),
        ("ComputeBasic", SAMPLING_TIME_BASED),
    ];
    assert_eq!(pick_index(&groups, SAMPLING_TIME_BASED), Some(2));
    assert_eq!(pick_index(&groups, SAMPLING_EVENT_BASED), Some(1));
    let others = [("RenderBasic", SAMPLING_TIME_BASED), ("MemoryProfile", SAMPLING_EVENT_BASED)];
    assert_eq!(pick_index(&others, SAMPLING_TIME_BASED), Some(0));
    assert_eq!(pick_index(&others, SAMPLING_EVENT_BASED), Some(1));
    assert_eq!(pick_index(&others[..1], SAMPLING_EVENT_BASED), None);
}

#[test]
fn a_group_is_described_once() {
    assert_eq!(
        group_text("TestOa", "TestOa", SAMPLING_TIME_BASED, 3, 49),
        "TestOa: time-based, domain 3, 49 metrics"
    );
    assert_eq!(
        group_text(
            "EuStallSampling",
            "EU stall sampling",
            SAMPLING_TIME_BASED | SAMPLING_EVENT_BASED,
            100,
            11
        ),
        "EuStallSampling (EU stall sampling): event-based, time-based, domain 100, 11 metrics"
    );
}

#[test]
fn the_access_line_names_the_settings_and_the_user() {
    let user = access(false);
    assert_eq!(user.line, "access: /proc/sys/dev/xe/observation_paranoid = 1; collected not as root");
    assert!(user.restricted);
    assert!(!access(true).restricted);
    let open = Access::new(&[(PARANOID_SYSCTLS[0], Some("0".to_owned()))], false);
    assert!(!open.restricted);
    let none = Access::new(&[(PARANOID_SYSCTLS[0], None), (PARANOID_SYSCTLS[1], None)], true);
    assert_eq!(none.line, "access: no observation setting found; collected as root");
}

#[test]
fn a_working_device_reports_the_data_read() {
    let text = report_text(&format!("{LOG_MD_LOADED}{B70_ROOT}"), &access(true), &ChildOutcome::Exited(0));
    assert_eq!(
        results(&text),
        [
            "0000:2d:00.0: 25 metric groups; streamer: ok, 131.6 KiB in 200 ms at a 1000 us period; query pool: ok"
        ]
    );
    assert!(text.contains("\n[device 0.0 streamer]\n  group: ComputeBasic\n"), "{text}");
    assert!(text.contains("  zetMetricQueryCreate: ZE_RESULT_SUCCESS\n"), "{text}");
    assert!(
        text.contains("\n[runtime log] (with ZET_ENABLE_METRICS=1 NEOReadDebugKeys=1 PrintL0MetricLogs=7)\n")
    );
    assert!(text.contains("  L0Metrics[D][@fn:loadMetricsDiscovery,ln:132]: loaded libigdmd.so.1"), "{text}");
}

#[test]
fn a_restricted_user_gets_the_first_failure_and_a_hint() {
    let text = report_text(B70_USER, &access(false), &ChildOutcome::Exited(0));
    let lines = results(&text);
    assert_eq!(
        lines[0],
        "0000:2d:00.0: 24 metric groups; \
         streamer: zetMetricStreamerOpen returned 0x7ffffffe (ZE_RESULT_ERROR_UNKNOWN); \
         query pool: zetMetricQueryPoolCreate returned 0x78000004 (ZE_RESULT_ERROR_INVALID_ARGUMENT)"
    );
    assert!(
        lines[1].starts_with("hint: the observation setting is 1 and the collection did not run as root")
    );
    assert_eq!(lines.len(), 2);
    // Root with the same failures gets no permission hint.
    let as_root = report_text(B70_USER, &access(true), &ChildOutcome::Exited(0));
    assert_eq!(results(&as_root).len(), 1);
}

#[test]
fn a_missing_metrics_discovery_is_named() {
    let text = report_text(LAPTOP, &access(false), &ChildOutcome::Exited(0));
    let lines = results(&text);
    assert_eq!(
        lines[0],
        "error: zeInit(ZE_INIT_FLAG_GPU_ONLY) returned 0x70020000 (ZE_RESULT_ERROR_DEPENDENCY_UNAVAILABLE) \
         with ZET_ENABLE_METRICS=1"
    );
    assert!(
        lines[1].starts_with("hint: the runtime cannot load Metrics Discovery (libigdmd.so.1)"),
        "{text}"
    );
    assert_eq!(lines.len(), 2, "{text}");
}

#[test]
fn a_device_without_groups_or_checks_says_so() {
    let output = "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
                  fact\tdevice 0.0\tmetric groups\t0\n\
                  call\tdevice 0.1\tzetMetricGroupGet\t2013265923\nend\n";
    let text = report_text(output, &access(true), &ChildOutcome::Exited(0));
    assert_eq!(
        results(&text),
        [
            "device 0.0: no metric groups; streamer: not checked; query pool: not checked",
            "device 0.1: zetMetricGroupGet returned 0x78000003 (ZE_RESULT_ERROR_UNSUPPORTED_FEATURE); \
             streamer: not checked; query pool: not checked",
        ]
    );
    let none = "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
                fact\tdevice 0.0\tmetric groups\t1\nfact\tdevice 0.0 query pool\tgroup\tnone is event-based\nend\n";
    let text = report_text(none, &access(true), &ChildOutcome::Exited(0));
    assert_eq!(
        results(&text),
        ["device 0.0: 1 metric groups; streamer: not checked; query pool: none is event-based"]
    );
}

#[cfg(unix)]
/// A child script that prints `output`, then the environment it got on stderr, and sleeps far
/// past any deadline.
fn hanging_child(dir: &Path, output: &str) -> Vec<String> {
    let script = dir.join("metrics-child");
    let printf: String = output.replace('\t', "\\t").replace('\n', "\\n");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '{printf}'\necho \"env: $ZET_ENABLE_METRICS $PrintL0MetricLogs\" >&2\nsleep 30\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    vec![script.to_string_lossy().into_owned()]
}

#[cfg(unix)]
#[test]
fn a_stuck_child_is_killed_and_gets_the_metrics_environment() {
    let dir = tempfile::tempdir().unwrap();
    let argv = hanging_child(
        dir.path(),
        "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\nfact\tdevice 0.0\tPCI\t0000:2d:00.0\n",
    );
    let started = Instant::now();
    let produced = check_with("tools/level-zero-metrics.txt", &argv, &access(true), Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(produced.status, Status::Collected);
    let text = String::from_utf8(produced.data).unwrap();
    assert!(text.contains("result: killed at the 1 s deadline in device 0.0\n"), "{text}");
    assert!(text.contains("  env: 1 7\n"), "{text}");
}

#[test]
fn a_child_that_does_not_start_fails_the_source() {
    let produced = check_with(
        "tools/level-zero-metrics.txt",
        &["/nonexistent/xe-bug-report".to_owned()],
        &access(true),
        Duration::from_secs(1),
    );
    assert_eq!(produced.status, Status::Failed);
    assert_eq!(produced.reason, "the metrics child: the executable was not found");
}
