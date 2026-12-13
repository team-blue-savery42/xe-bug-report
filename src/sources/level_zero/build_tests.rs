// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/level_zero/build.rs`. No GPU: the protocol is given as text, as the
//! child printed it on an i915 laptop, and the child is a shell script.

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

/// The laptop (Raptor Lake, i915): the kernel builds.
const LAPTOP: &str = "loader\tok\n\
fact\tloader\tfile\t/usr/lib/libze_loader.so.1\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tdevice 0.0\tname\tIntel(R) UHD Graphics\n\
fact\tdevice 0.0\tPCI\t0000:00:02.0\n\
call\tdevice 0.0\tzeModuleCreate\t0\n\
fact\tdevice 0.0\tbuild time\t46 ms\n\
fact\tdevice 0.0\tnative binary\t4.7 KiB\n\
call\tdevice 0.0\tzeKernelCreate(xe_bug_report_probe)\t0\n\
end\n";

/// A compiler that rejects the module, with its build log (`ZE_RESULT_ERROR_MODULE_BUILD_FAILURE`).
const BUILD_FAILS: &str = "loader\tok\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tdevice 0.0\tPCI\t0000:2d:00.0\n\
call\tdevice 0.0\tzeModuleCreate\t1879048196\n\
fact\tdevice 0.0\tbuild time\t812 ms\n\
fact\tdevice 0.0\tbuild log\terror: unsupported device\n\
fact\tdevice 0.0\tbuild log\terror: backend compiler failed build.\n\
end\n";

/// A module that builds without the kernel (the laptop with a truncated SPIR-V module).
const NO_KERNEL: &str = "loader\tok\n\
call\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\n\
fact\tdevice 0.0\tPCI\t0000:00:02.0\n\
call\tdevice 0.0\tzeModuleCreate\t0\n\
fact\tdevice 0.0\tbuild time\t3 ms\n\
fact\tdevice 0.0\tnative binary\t1.3 KiB\n\
call\tdevice 0.0\tzeKernelCreate(xe_bug_report_probe)\t2013265937\n\
end\n";

fn report_text(output: &str, outcome: &ChildOutcome) -> String {
    let report = parse_report(output);
    format_report(&report, &child_end(outcome, report.ended), CHILD_DEADLINE, false)
}

fn results(text: &str) -> Vec<&str> {
    text.lines().filter_map(|line| line.strip_prefix("result: ")).collect()
}

#[test]
fn a_device_that_builds_reports_the_time_and_the_binary() {
    let text = report_text(LAPTOP, &ChildOutcome::Exited(0));
    assert_eq!(results(&text), ["0000:00:02.0: built in 46 ms, native binary 4.7 KiB, kernel created"]);
    assert!(text.contains("\n[device 0.0]\n  name: Intel(R) UHD Graphics\n"), "{text}");
    assert!(text.contains("compiler cache is off"), "{text}");
    assert!(text.contains("[other output] (with NEO_CACHE_PERSISTENT=0)\n  (none)\n"), "{text}");
}

#[test]
fn a_failed_build_names_the_call_and_the_first_log_line() {
    let text = report_text(BUILD_FAILS, &ChildOutcome::Exited(0));
    let results = results(&text);
    assert_eq!(results.len(), 1, "{text}");
    assert!(
        results[0].starts_with(
            "0000:2d:00.0: zeModuleCreate returned 0x70000004 (ZE_RESULT_ERROR_MODULE_BUILD_FAILURE)"
        ),
        "{text}"
    );
    assert!(results[0].ends_with("; build log: error: unsupported device"), "{text}");
    assert!(
        text.contains(
            "  build log: error: unsupported device\n  build log: error: backend compiler failed build.\n"
        ),
        "{text}"
    );
}

#[test]
fn a_module_without_the_kernel_fails_at_kernel_creation() {
    let text = report_text(NO_KERNEL, &ChildOutcome::Exited(0));
    let results = results(&text);
    assert!(
        results[0].starts_with("0000:00:02.0: zeKernelCreate(xe_bug_report_probe) returned 0x78000011 (ZE_RESULT_ERROR_INVALID_KERNEL_NAME)"),
        "{text}"
    );
}

#[test]
fn a_missing_loader_or_device_says_so() {
    let text = report_text(
        "loader\terror\tlibze_loader.so.1: cannot open shared object file\nend\n",
        &ChildOutcome::Exited(0),
    );
    assert_eq!(
        results(&text),
        [format!("loader not found: {LOADER}: libze_loader.so.1: cannot open shared object file")]
    );
    let text = report_text(
        "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\nend\n",
        &ChildOutcome::Exited(0),
    );
    assert_eq!(results(&text), ["no devices"]);
}

#[test]
fn a_device_whose_context_fails_is_not_built() {
    let entries = [
        Entry::Fact("PCI".to_owned(), "0000:03:00.0".to_owned()),
        Entry::Call("zeContextCreate".to_owned(), 1_879_048_194),
    ];
    assert!(
        device_line("device 0.0", &entries).starts_with("0000:03:00.0: zeContextCreate returned 0x70000002")
    );
    assert_eq!(device_line("device 0.1", &[]), "device 0.1: not built");
}

#[cfg(unix)]
/// A child script that prints `output`, then the environment it got on stderr, and sleeps far
/// past any deadline.
fn hanging_child(dir: &Path, output: &str) -> Vec<String> {
    let script = dir.join("build-child");
    let printf: String = output.replace('\t', "\\t").replace('\n', "\\n");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '{printf}'\necho \"env: $NEO_CACHE_PERSISTENT\" >&2\nsleep 30\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    vec![script.to_string_lossy().into_owned()]
}

#[cfg(unix)]
#[test]
fn a_stuck_child_is_killed_and_runs_without_the_compiler_cache() {
    let dir = tempfile::tempdir().unwrap();
    let argv = hanging_child(
        dir.path(),
        "loader\tok\ncall\tloader\tzeInit(ZE_INIT_FLAG_GPU_ONLY)\t0\nfact\tdevice 0.0\tPCI\t0000:2d:00.0\n",
    );
    let started = Instant::now();
    let produced = build_with("tools/level-zero-build.txt", &argv, Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(produced.status, Status::Collected);
    let text = String::from_utf8(produced.data).unwrap();
    assert!(text.contains("result: 0000:2d:00.0: not built\n"), "{text}");
    assert!(text.contains("result: killed at the 1 s deadline in device 0.0\n"), "{text}");
    assert!(text.contains("  env: 0\n"), "{text}");
}

#[test]
fn a_child_that_does_not_start_fails_the_source() {
    let produced = build_with(
        "tools/level-zero-build.txt",
        &["/nonexistent/xe-bug-report".to_owned()],
        Duration::from_secs(1),
    );
    assert_eq!(produced.status, Status::Failed);
    assert_eq!(produced.reason, "the compile child: the executable was not found");
}
