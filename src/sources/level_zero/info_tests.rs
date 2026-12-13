// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/level_zero_info.rs`. No GPU: the protocol is given as text,
//! and the child is a shell script.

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

/// What the child printed on a B70 workstation, interleaved with loader log lines.
const B70: &str = "loader\tok\n\
[2026-12-06 19:15:19.849] [thread-id: 1] [info] Loader Version 1.34.0\n\
ZE_LOADER_DEBUG_TRACE:Loading Driver libze_intel_gpu.so.1 succeeded from: /usr/lib/libze_intel_gpu.so.1\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tloader\tdrivers\t1\n\
fact\tdriver 0\tAPI version\t1.18\n\
fact\tdriver 0\tdriver version\t17014020 (0x1039d04; 1.3.40196 as major.minor.build)\n\
fact\tdriver 0\tdevices\t1\n\
fact\tdevice 0.0\tname\tIntel(R) Arc(TM) Pro B70 Graphics\n\
fact\tdevice 0.0\tIP version\t0x05004004 (20.1.4)\n\
fact\tdevice 0.0\tPCI\t0000:03:00.0, max Gen 5 x16, 58.4 GiB/s\n\
call\tdevice 0.0\tzeDeviceGetSubDevices\t4294967295\n\
call\tsysman\tzesInit\t0\n\
fact\tsysman\tdrivers\t1\n\
fact\tsysman device 0.0\tPCI address\t0000:03:00.0\n\
fact\tsysman device 0.0\tfirmware 0\tGSC 102.1.1.123\n\
end\n";

fn report_text(output: &str, outcome: &ChildOutcome) -> String {
    let report = parse_report(output);
    format_report(&report, &child_end(outcome, report.ended), CHILD_DEADLINE, false)
}

fn result_line(text: &str) -> &str {
    text.lines().find_map(|line| line.strip_prefix("result: ")).unwrap_or_default()
}

#[test]
fn the_protocol_parses_and_the_rest_is_loader_log() {
    let report = parse_report(B70);
    assert_eq!(report.loader, Some(Ok(())));
    assert!(report.ended);
    let names: Vec<&str> = report.sections.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["loader", "driver 0", "device 0.0", "sysman", "sysman device 0.0"]);
    assert_eq!(report.sections[0].1[0], Entry::Call("zeInit(ZE_INIT_FLAG_GPU_ONLY)".to_owned(), 0));
    assert_eq!(
        report.sections[2].1[3],
        Entry::Call("zeDeviceGetSubDevices".to_owned(), ZE_RESULT_MISSING_ENTRY_POINT)
    );
    assert_eq!(report.log.len(), 2);
    assert!(report.log[1].starts_with("ZE_LOADER_DEBUG_TRACE:Loading Driver libze_intel_gpu.so.1"));
    // A call line whose code is not a number is dropped, not taken for log.
    assert_eq!(parse_report("call\ts\tf\tx\n"), InfoReport::default());
}

#[test]
fn the_report_groups_facts_by_section() {
    let text = report_text(B70, &ChildOutcome::Exited(0));
    assert_eq!(result_line(&text), "1 devices on 1 drivers; Sysman: ZE_RESULT_SUCCESS, 1 devices");
    assert!(
        text.contains(&format!(
            "[loader]\n  {LOADER} loaded\n  zeInit(ZE_INIT_FLAG_GPU_ONLY): ZE_RESULT_SUCCESS\n  drivers: 1\n"
        )),
        "{text}"
    );
    assert!(text.contains("\n[device 0.0]\n  name: Intel(R) Arc(TM) Pro B70 Graphics\n"), "{text}");
    assert!(text.contains("  zeDeviceGetSubDevices: not exported by this loader\n"), "{text}");
    assert!(
        text.contains("\n[sysman device 0.0]\n  PCI address: 0000:03:00.0\n  firmware 0: GSC 102.1.1.123\n")
    );
    assert!(text.contains("\n[loader log] (with ZEL_ENABLE_LOADER_LOGGING=1 "), "{text}");
    assert!(text.contains("  ZE_LOADER_DEBUG_TRACE:Loading Driver"), "{text}");
    assert!(!text.contains("was killed"), "{text}");
}

#[test]
fn failures_before_the_devices_are_the_result() {
    let missing = "loader\terror\tlibze_loader.so.1: cannot open shared object file\nend\n";
    let text = report_text(missing, &ChildOutcome::Exited(0));
    assert_eq!(
        result_line(&text),
        format!("loader not found: {LOADER}: libze_loader.so.1: cannot open shared object file")
    );
    assert!(text.contains("[loader log] (") && text.contains("  (none)\n"), "{text}");
    let init = "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t2013265921\nend\n";
    assert_eq!(
        result_line(&report_text(init, &ChildOutcome::Exited(0))),
        "error: zeInit returned 0x78000001 (ZE_RESULT_ERROR_UNINITIALIZED)"
    );
    let no_sysman = "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\ncall\tsysman\tzesInit\t4294967295\nend\n";
    assert_eq!(
        result_line(&report_text(no_sysman, &ChildOutcome::Exited(0))),
        "0 devices on 0 drivers; Sysman: not exported by this loader, 0 devices"
    );
}

#[test]
fn a_child_that_stops_early_says_where() {
    let partial = "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\nfact\tdevice 0.0\tname\tX\n";
    let text = report_text(partial, &ChildOutcome::TimedOut);
    assert_eq!(result_line(&text), "killed at the 15 s deadline in device 0.0");
    assert!(text.contains("The child did not finish within 15 s and was killed."), "{text}");
    assert!(text.contains("  name: X\n"), "{text}");
    assert_eq!(
        result_line(&report_text(partial, &ChildOutcome::Exited(3))),
        "the child ended in device 0.0: exit code 3"
    );
    // A crash is named the way the platform reports it (a signal through the shell's 128 + n).
    #[cfg(unix)]
    assert_eq!(
        result_line(&report_text(partial, &ChildOutcome::Exited(139))),
        "the child ended in device 0.0: killed by signal 11 (SIGSEGV)"
    );
}

#[test]
fn values_are_decoded() {
    assert_eq!(flag_names(0, DEVICE_FLAGS), "none");
    assert_eq!(flag_names(0b1001, DEVICE_FLAGS), "integrated, on-demand paging");
    assert_eq!(flag_names(0b1_0011, QUEUE_GROUP_FLAGS), "compute, copy, 0x10");
    assert_eq!(flag_names(1 << 3 | 1 << 9, THROTTLE_REASONS), "thermal limit, power");
    assert_eq!(enum_name(17, MEMORY_TYPES), "GDDR6");
    assert_eq!(enum_name(0x7fff_ffff, MEMORY_TYPES), "unknown");
    assert_eq!(enum_name(99, MEMORY_HEALTH), "99");
    assert_eq!(api_version(0x1_0012), "1.18");
    assert_eq!(ip_version(0x0300_c000), "0x0300c000 (12.3.0)");
    assert_eq!(ip_version(0x0500_4004), "0x05004004 (20.1.4)");
    assert_eq!(driver_version(0x0103_9d04), "17014020 (0x1039d04; 1.3.40196 as major.minor.build)");
    assert_eq!(pci_address(&PciAddress { domain: 0, bus: 3, device: 0, function: 0 }), "0000:03:00.0");
    assert_eq!(pci_speed(&PciSpeed { generation: -1, width: -1, max_bandwidth: -1 }), "Gen ? x?");
    assert_eq!(
        pci_speed(&PciSpeed { generation: 4, width: 16, max_bandwidth: 1024 }),
        "Gen 4 x16, 1.0 KiB/s"
    );
    assert_eq!(mhz(-1.0), "unknown");
    assert_eq!(mhz(2400.4), "2400 MHz");
    assert_eq!(describe_call(0), "ZE_RESULT_SUCCESS");
    assert_eq!(describe_call(ZE_RESULT_MISSING_ENTRY_POINT), "not exported by this loader");
}

#[cfg(unix)]
/// A child script that prints `output` and then sleeps far past any deadline.
fn hanging_child(dir: &Path, output: &str) -> Vec<String> {
    let script = dir.join("info-child");
    let printf: String = output.replace('\t', "\\t").replace('\n', "\\n");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '{printf}'\necho \"log: $ZEL_LOADER_LOG_CONSOLE\" >&2\nsleep 30\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    vec![script.to_string_lossy().into_owned()]
}

#[cfg(unix)]
#[test]
fn a_stuck_child_is_killed_and_its_loader_log_kept() {
    let dir = tempfile::tempdir().unwrap();
    let argv = hanging_child(dir.path(), "loader\tok\n");
    let started = Instant::now();
    let produced = enumerate_with("tools/level-zero.txt", &argv, Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(produced.status, Status::Collected);
    let text = String::from_utf8(produced.data).unwrap();
    assert_eq!(result_line(&text), "killed at the 1 s deadline in loader");
    // The loader log switches reach the child's environment; its stderr is the loader log.
    assert!(text.contains("  log: 1\n"), "{text}");
}

#[test]
fn a_child_that_does_not_start_fails_the_source() {
    let produced = enumerate_with(
        "tools/level-zero.txt",
        &["/nonexistent/xe-bug-report".to_owned()],
        Duration::from_secs(1),
    );
    assert_eq!(produced.status, Status::Failed);
    assert_eq!(produced.reason, "the enumeration child: the executable was not found");
}
