// SPDX-License-Identifier: MIT
//! `tools/opencl.txt` on Windows: the OpenCL platforms and devices as the ICD loader reports them,
//! where `clinfo` does not exist.
//!
//! A child process (this executable started again with [`CHILD_ARG`], killed with its process tree
//! at [`CHILD_DEADLINE`]) loads the ICD loader and writes, for every platform, its name, vendor,
//! version and profile, and for every device its name, type, vendor id, device, driver and OpenCL C
//! versions, compute units, clock and memory sizes. A query that fails is written with its result
//! code and the next one runs. The child prints the report itself, one flushed line at a time, so
//! a kill keeps everything before the call that hung. Nothing is created on a device.

use std::fmt::Write as _;
use std::io::Write;
use std::time::Duration;

use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, run_child, self_executable_path};
use crate::sources::level_zero::{ChildEnd, child_end};
use crate::sys::opencl::{
    CL_MISSING_ENTRY_POINT, ClResult, DEVICE_GLOBAL_MEM_SIZE, DEVICE_MAX_CLOCK_FREQUENCY,
    DEVICE_MAX_COMPUTE_UNITS, DEVICE_MAX_MEM_ALLOC_SIZE, DEVICE_NAME, DEVICE_OPENCL_C_VERSION, DEVICE_TYPE,
    DEVICE_VENDOR, DEVICE_VENDOR_ID, DEVICE_VERSION, DRIVER_VERSION, Device, LOADER, OpenCl, PLATFORM_NAME,
    PLATFORM_PROFILE, PLATFORM_VENDOR, PLATFORM_VERSION,
};
use crate::units::Bytes;

/// The argument that makes the executable run the OpenCL child instead of a collection.
pub const CHILD_ARG: &str = "--opencl-child";
/// How long the child may run before it is killed.
pub const CHILD_DEADLINE: Duration = Duration::from_secs(15);
/// Time the source gets: the child's deadline, the kill and reap, and starting it.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CHILD_DEADLINE.as_secs() + 10);
/// Largest child output kept.
const OUTPUT_MAX: Bytes = Bytes::kib(128);
/// The line the child ends a complete report with.
const END: &str = "end";
/// The names of the `CL_DEVICE_TYPE_*` bits.
const DEVICE_TYPES: &[&str] = &["default", "CPU", "GPU", "accelerator", "custom"];

/// The `CL_*` name of a code, for the codes the listing and the compile check can meet.
#[must_use]
pub fn result_name(code: ClResult) -> Option<&'static str> {
    Some(match code {
        0 => "CL_SUCCESS",
        -1 => "CL_DEVICE_NOT_FOUND",
        -2 => "CL_DEVICE_NOT_AVAILABLE",
        -3 => "CL_COMPILER_NOT_AVAILABLE",
        -5 => "CL_OUT_OF_RESOURCES",
        -6 => "CL_OUT_OF_HOST_MEMORY",
        -11 => "CL_BUILD_PROGRAM_FAILURE",
        -30 => "CL_INVALID_VALUE",
        -32 => "CL_INVALID_PLATFORM",
        -33 => "CL_INVALID_DEVICE",
        -34 => "CL_INVALID_CONTEXT",
        -43 => "CL_INVALID_BUILD_OPTIONS",
        -44 => "CL_INVALID_PROGRAM",
        -45 => "CL_INVALID_PROGRAM_EXECUTABLE",
        -46 => "CL_INVALID_KERNEL_NAME",
        -1001 => "CL_PLATFORM_NOT_FOUND_KHR",
        _ => return None,
    })
}

/// A result code as written: `-1001 (CL_PLATFORM_NOT_FOUND_KHR)`, the bare number when the name is
/// unknown, or what a missing entry point means.
#[must_use]
pub fn describe(code: ClResult) -> String {
    if code == CL_MISSING_ENTRY_POINT {
        return "not exported by this loader".to_owned();
    }
    result_name(code).map_or_else(|| code.to_string(), |name| format!("{code} ({name})"))
}

/// The names of the set device type bits.
#[must_use]
pub fn device_type(bits: u64) -> String {
    let names: Vec<&str> = DEVICE_TYPES
        .iter()
        .enumerate()
        .filter(|(bit, _)| bits & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect();
    if names.is_empty() { format!("{bits:#x}") } else { names.join(", ") }
}

/// Writes one line and flushes it.
pub(super) fn line(out: &mut dyn Write, text: &str) {
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// `  <key>: <value>`, or the call that failed.
fn value<T>(
    out: &mut dyn Write,
    indent: &str,
    key: &str,
    result: Result<T, ClResult>,
    format: impl FnOnce(T) -> String,
) {
    match result {
        Ok(value) => line(out, &format!("{indent}{key}: {}", format(value))),
        Err(code) => line(out, &format!("{indent}{key}: failed, {}", describe(code))),
    }
}

/// The OpenCL child: loads the ICD loader and writes the report to `out`. Returns the exit code (0
/// whenever the report was written to the end).
pub fn child_main(out: &mut dyn Write) -> i32 {
    let opencl = match OpenCl::load() {
        Ok(opencl) => opencl,
        Err(error) => {
            line(out, &format!("loader: {LOADER} not loaded: {error}"));
            line(out, END);
            return 0;
        }
    };
    line(out, &format!("loader: {}", opencl.file().unwrap_or(LOADER)));
    match opencl.platforms() {
        Ok(platforms) => {
            line(out, &format!("platforms: {}", platforms.len()));
            for (p, platform) in platforms.into_iter().enumerate() {
                let name = opencl.platform_text(platform, PLATFORM_NAME).unwrap_or_default();
                line(out, &format!("\n[platform {p}] {name}"));
                for (key, param) in [
                    ("vendor", PLATFORM_VENDOR),
                    ("version", PLATFORM_VERSION),
                    ("profile", PLATFORM_PROFILE),
                ] {
                    value(out, "  ", key, opencl.platform_text(platform, param), |text| text);
                }
                match opencl.devices(platform) {
                    Ok(devices) => {
                        line(out, &format!("  devices: {}", devices.len()));
                        for (d, device) in devices.into_iter().enumerate() {
                            describe_device(&opencl, device, &format!("{p}.{d}"), out);
                        }
                    }
                    Err(code) => line(out, &format!("  devices: clGetDeviceIDs failed, {}", describe(code))),
                }
            }
        }
        Err(code) => line(out, &format!("platforms: clGetPlatformIDs failed, {}", describe(code))),
    }
    line(out, END);
    0
}

/// The properties of one device.
fn describe_device(opencl: &OpenCl, device: Device, id: &str, out: &mut dyn Write) {
    let name = opencl.device_text(device, DEVICE_NAME).unwrap_or_default();
    line(out, &format!("  [device {id}] {name}"));
    let indent = "    ";
    value(out, indent, "type", opencl.device_number(device, DEVICE_TYPE), device_type);
    value(out, indent, "vendor", opencl.device_text(device, DEVICE_VENDOR), |text| text);
    value(out, indent, "vendor id", opencl.device_number(device, DEVICE_VENDOR_ID), |id| {
        format!("{id:#06x}")
    });
    for (key, param) in [
        ("device version", DEVICE_VERSION),
        ("driver version", DRIVER_VERSION),
        ("OpenCL C version", DEVICE_OPENCL_C_VERSION),
    ] {
        value(out, indent, key, opencl.device_text(device, param), |text| text);
    }
    value(out, indent, "compute units", opencl.device_number(device, DEVICE_MAX_COMPUTE_UNITS), |n| {
        n.to_string()
    });
    value(out, indent, "max clock", opencl.device_number(device, DEVICE_MAX_CLOCK_FREQUENCY), |mhz| {
        format!("{mhz} MHz")
    });
    value(out, indent, "global memory", opencl.device_number(device, DEVICE_GLOBAL_MEM_SIZE), |b| {
        Bytes(b).human()
    });
    value(out, indent, "max allocation", opencl.device_number(device, DEVICE_MAX_MEM_ALLOC_SIZE), |b| {
        Bytes(b).human()
    });
}

/// The `result:` line from what the child wrote and how it ended.
fn summary(output: &str, end: &ChildEnd, deadline: Duration) -> String {
    match end {
        ChildEnd::Killed => return format!("killed at the {} s deadline", deadline.as_secs()),
        ChildEnd::Ended(reason) => return format!("the child ended before finishing: {reason}"),
        ChildEnd::Finished => {}
    }
    if let Some(error) =
        output.lines().find_map(|l| l.strip_prefix("loader: ").filter(|l| l.contains(" not loaded: ")))
    {
        return format!("loader {error}");
    }
    if let Some(error) = output.lines().find_map(|l| l.strip_prefix("platforms: clGetPlatformIDs failed, ")) {
        return format!("clGetPlatformIDs returned {error}");
    }
    let platforms = output.lines().filter(|l| l.starts_with("[platform ")).count();
    let devices = output.lines().filter(|l| l.starts_with("  [device ")).count();
    format!("{platforms} platforms, {devices} devices")
}

/// The text of `tools/opencl.txt` from the child's output.
#[must_use]
pub fn format_report(output: &str, end: &ChildEnd, deadline: Duration, truncated: bool) -> String {
    let body: Vec<&str> = output.lines().filter(|l| *l != END).collect();
    let mut text = format!(
        "OpenCL platforms and devices as the ICD loader reports them; nothing is created on a device. \
         In a child process killed after {} s.\n\nresult: {}\n\n",
        deadline.as_secs(),
        summary(output, end, deadline)
    );
    for l in body {
        let _ = writeln!(text, "{l}");
    }
    if truncated {
        let _ = writeln!(text, "(output cut at {})", OUTPUT_MAX.human());
    }
    text
}

/// Runs `argv` as the OpenCL child with `deadline` and turns what it printed into the report.
#[must_use]
pub fn list_with(rel_path: &str, argv: &[String], deadline: Duration) -> Produced {
    let result = run_child(argv, deadline, OUTPUT_MAX);
    if matches!(result.outcome, ChildOutcome::NotFound | ChildOutcome::SpawnFailed(_))
        && let ChildEnd::Ended(reason) = child_end(&result.outcome, false)
    {
        return Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Failed,
            reason: format!("the OpenCL child: {reason}"),
            ..Produced::default()
        };
    }
    let output = String::from_utf8_lossy(&result.output);
    let ended = output.lines().any(|l| l == END);
    let end = child_end(&result.outcome, ended);
    Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Collected,
        data: format_report(&output, &end, deadline, result.truncated).into_bytes(),
        reason: String::new(),
        via: format!("xe-bug-report {CHILD_ARG} ({LOADER})"),
    }
}

/// The `tools/opencl.txt` source: runs this executable as the OpenCL child.
#[must_use]
pub fn opencl_list(rel_path: &str) -> Vec<Produced> {
    let Some(executable) = self_executable_path() else {
        return vec![Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Failed,
            reason: "cannot locate the xe-bug-report executable to run the OpenCL listing".to_owned(),
            ..Produced::default()
        }];
    };
    vec![list_with(
        rel_path,
        &[executable.to_string_lossy().into_owned(), CHILD_ARG.to_owned()],
        CHILD_DEADLINE,
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "opencl_tests.rs"]
mod tests;
