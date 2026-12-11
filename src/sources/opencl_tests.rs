// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/opencl.rs`. No GPU: the child's output is given as text, as it
//! printed it on a B70 under Windows, and the child is a shell script.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::time::Instant;

use super::*;

const B70: &str = concat!(
    "loader: C:\\WINDOWS\\SYSTEM32\\OpenCL.dll\n",
    "platforms: 1\n",
    "\n",
    "[platform 0] Intel(R) OpenCL Graphics\n",
    "  vendor: Intel(R) Corporation\n",
    "  version: OpenCL 3.0 \n",
    "  profile: FULL_PROFILE\n",
    "  devices: 1\n",
    "  [device 0.0] Intel(R) Arc(TM) Pro B70 Graphics\n",
    "    type: GPU\n",
    "    max allocation: failed, -30 (CL_INVALID_VALUE)\n",
    "end\n",
);

fn result(text: &str) -> &str {
    text.lines().find_map(|line| line.strip_prefix("result: ")).unwrap_or_default()
}

#[test]
fn codes_and_types_are_named() {
    assert_eq!(describe(-1001), "-1001 (CL_PLATFORM_NOT_FOUND_KHR)");
    assert_eq!(describe(-9999), "-9999");
    assert_eq!(describe(crate::sys::opencl::CL_MISSING_ENTRY_POINT), "not exported by this loader");
    assert_eq!(device_type(1 << 2), "GPU");
    assert_eq!(device_type((1 << 1) | (1 << 2)), "CPU, GPU");
    assert_eq!(device_type(1 << 40), "0x10000000000");
}

#[test]
fn a_complete_listing_counts_platforms_and_devices() {
    let text = format_report(B70, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(result(&text), "1 platforms, 1 devices");
    assert!(
        text.contains("\n[platform 0] Intel(R) OpenCL Graphics\n  vendor: Intel(R) Corporation\n"),
        "{text}"
    );
    assert!(text.contains("    max allocation: failed, -30 (CL_INVALID_VALUE)\n"), "{text}");
    assert!(!text.lines().any(|l| l == "end"), "{text}");
}

#[test]
fn a_missing_loader_or_no_platform_is_the_result() {
    let missing =
        "loader: OpenCL.dll not loaded: The specified module could not be found. (os error 126)\nend\n";
    let text = format_report(missing, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(
        result(&text),
        "loader OpenCL.dll not loaded: The specified module could not be found. (os error 126)"
    );
    let none =
        "loader: OpenCL.dll\nplatforms: clGetPlatformIDs failed, -1001 (CL_PLATFORM_NOT_FOUND_KHR)\nend\n";
    let text = format_report(none, &ChildEnd::Finished, CHILD_DEADLINE, false);
    assert_eq!(result(&text), "clGetPlatformIDs returned -1001 (CL_PLATFORM_NOT_FOUND_KHR)");
}

#[cfg(unix)]
#[test]
fn a_stuck_child_is_killed_and_its_lines_kept() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("opencl-child");
    std::fs::write(&script, "#!/bin/sh\nprintf 'loader: libOpenCL.so.1\\nplatforms: 1\\n'\nsleep 30\n")
        .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = Instant::now();
    let produced =
        list_with("tools/opencl.txt", &[script.to_string_lossy().into_owned()], Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    assert_eq!(produced.status, Status::Collected);
    let text = String::from_utf8(produced.data).unwrap();
    assert_eq!(result(&text), "killed at the 1 s deadline");
    assert!(text.contains("\nplatforms: 1\n"), "{text}");
}

#[test]
fn a_child_that_does_not_start_fails_the_source() {
    let produced =
        list_with("tools/opencl.txt", &["/nonexistent/xe-bug-report".to_owned()], Duration::from_secs(1));
    assert_eq!(produced.status, Status::Failed);
    assert_eq!(produced.reason, "the OpenCL child: the executable was not found");
}
