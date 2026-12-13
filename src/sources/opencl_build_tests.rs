// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/opencl_build.rs`. No GPU: the child's output is given as text, as it
//! printed it on an i915 laptop with the compute runtime and rusticl, and the child is a shell
//! script.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::time::Instant;

use super::*;

/// The laptop: the compute runtime and rusticl both build the kernel.
const LAPTOP: &str = concat!(
    "loader: /usr/lib/libOpenCL.so.1\n",
    "\n",
    "[platform 0] Intel(R) OpenCL Graphics (integrated)\n",
    "  [device 0.0] Intel(R) UHD Graphics\n",
    "    PCI: 0000:00:02.0\n",
    "    build time: 92 ms\n",
    "    binary: 4.8 KiB\n",
    "    outcome: built in 92 ms, binary 4.8 KiB, kernel created\n",
    "\n",
    "[platform 1] rusticl\n",
    "  [device 1.0] Mesa Intel(R) Graphics (RPL-U)\n",
    "    PCI: 0000:00:02.0\n",
    "    build time: 16 ms\n",
    "    binary: 1.6 KiB\n",
    "    outcome: built in 16 ms, binary 1.6 KiB, kernel created\n",
    "end\n",
);

/// A front end that rejects the source, on a device without the PCI extension.
const BUILD_FAILS: &str = concat!(
    "loader: /usr/lib/libOpenCL.so.1\n",
    "\n",
    "[platform 0] Intel(R) OpenCL Graphics\n",
    "  [device 0.0] Intel(R) Arc(TM) Pro B70 Graphics\n",
    "    build log: error: unknown target device\n",
    "    build log: error: backend compiler failed build.\n",
    "    build time: 640 ms\n",
    "    clBuildProgram: failed, -11 (CL_BUILD_PROGRAM_FAILURE)\n",
    "    outcome: clBuildProgram returned -11 (CL_BUILD_PROGRAM_FAILURE); build log: error: unknown target device\n",
    "end\n",
);

fn results(text: &str) -> Vec<&str> {
    text.lines().filter_map(|line| line.strip_prefix("result: ")).collect()
}

#[test]
fn every_gpu_gets_a_result_named_by_address_and_platform() {
    let text = format_report(LAPTOP, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(
        results(&text),
        [
            "0000:00:02.0 on Intel(R) OpenCL Graphics (integrated): built in 92 ms, binary 4.8 KiB, kernel created",
            "0000:00:02.0 on rusticl: built in 16 ms, binary 1.6 KiB, kernel created",
        ]
    );
    assert!(
        text.contains("\n[platform 1] rusticl\n  [device 1.0] Mesa Intel(R) Graphics (RPL-U)\n"),
        "{text}"
    );
    assert!(!text.contains("outcome:"), "{text}");
    assert!(!text.lines().any(|l| l == "end"), "{text}");
}

#[test]
fn a_failed_build_keeps_its_log_and_names_the_call() {
    let text = format_report(BUILD_FAILS, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(
        results(&text),
        ["device 0.0 on Intel(R) OpenCL Graphics: clBuildProgram returned -11 (CL_BUILD_PROGRAM_FAILURE); \
             build log: error: unknown target device"]
    );
    assert!(text.contains("    build log: error: backend compiler failed build.\n"), "{text}");
}

#[test]
fn a_missing_loader_no_gpu_or_an_unfinished_device_is_the_result() {
    let missing = "loader: libOpenCL.so.1 not loaded: libOpenCL.so.1: cannot open shared object file\nend\n";
    let text = format_report(missing, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(
        results(&text),
        ["loader libOpenCL.so.1 not loaded: libOpenCL.so.1: cannot open shared object file"]
    );
    let none = "loader: /usr/lib/libOpenCL.so.1\n\n[platform 0] Portable Computing Language\n  no GPU devices\nend\n";
    let text = format_report(none, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(results(&text), ["no GPU devices"]);
    let stuck = "loader: /usr/lib/libOpenCL.so.1\n\n[platform 0] Intel(R) OpenCL Graphics\n  [device 0.0] B70\n    PCI: 0000:2d:00.0\n";
    let text = format_report(stuck, &ChildEnd::Killed, CHILD_DEADLINE, false);
    assert_eq!(
        results(&text),
        ["0000:2d:00.0 on Intel(R) OpenCL Graphics: not finished", "killed at the 30 s deadline"]
    );
}

#[test]
fn the_pci_bus_info_is_formatted_like_a_pci_address() {
    let bytes: Vec<u8> = [0u32, 0x2d, 0, 0].iter().flat_map(|v| v.to_ne_bytes()).collect();
    assert_eq!(pci_bus_info(&bytes), "0000:2d:00.0");
    assert_eq!(pci_bus_info(&[]), "0000:00:00.0");
}

#[cfg(unix)]
#[test]
fn a_stuck_child_is_killed_and_runs_without_the_compiler_cache() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("opencl-build-child");
    std::fs::write(&script, "#!/bin/sh\necho \"cache: $NEO_CACHE_PERSISTENT\"\nsleep 30\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = Instant::now();
    let produced = build_with(
        "tools/opencl-build.txt",
        &[script.to_string_lossy().into_owned()],
        Duration::from_secs(1),
    );
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    let text = String::from_utf8(produced.data).unwrap();
    assert!(text.contains("result: killed at the 1 s deadline\n"), "{text}");
    assert!(text.contains("\ncache: 0\n"), "{text}");
}

#[test]
fn a_child_that_does_not_start_fails_the_source() {
    let produced = build_with(
        "tools/opencl-build.txt",
        &["/nonexistent/xe-bug-report".to_owned()],
        Duration::from_secs(1),
    );
    assert_eq!(produced.status, Status::Failed);
    assert_eq!(produced.reason, "the OpenCL compile child: the executable was not found");
}
