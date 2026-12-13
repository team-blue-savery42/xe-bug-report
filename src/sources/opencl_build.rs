// SPDX-License-Identifier: MIT
//! `tools/opencl-build.txt`: whether each GPU's OpenCL driver compiles a kernel from source.
//!
//! Building from OpenCL C runs the front end (`libigdfcl` and opencl-clang in the compute runtime)
//! before the graphics compiler, so it checks more than the SPIR-V build of
//! [`super::level_zero::build`]. A child process (this executable started again with
//! [`CHILD_ARG`], killed with its process tree at [`CHILD_DEADLINE`]) loads the ICD loader and,
//! for every GPU device of every platform, creates a context, builds [`probe_kernel::SOURCE`] and
//! creates the kernel; it records the build time, the build log and the size of the binary.
//! Nothing runs on a device. The compiler caches are off in the child ([`BUILD_ENV`]). The child prints the report itself, one flushed line at a time, and ends each
//! device with an `outcome:` line that the parent gathers at the top.

use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, run_child_with_env, self_executable_path};
use crate::sources::level_zero::{ChildEnd, child_end};
use crate::sources::opencl::{describe, line};
use crate::sources::probe_kernel;
use crate::sys::opencl::{
    DEVICE_NAME, DEVICE_PCI_BUS_INFO, DEVICE_TYPE_GPU, Device, LOADER, OpenCl, PLATFORM_NAME, Platform,
};
use crate::units::Bytes;

/// The argument that makes the executable run the OpenCL compile child instead of a collection.
pub const CHILD_ARG: &str = "--opencl-build-child";
/// How long the child may run before it is killed: loading the front end and the compiler and
/// building takes about a second per device.
pub const CHILD_DEADLINE: Duration = Duration::from_secs(30);
/// Time the source gets: the child's deadline, the kill and reap, and starting it.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CHILD_DEADLINE.as_secs() + 10);
/// Set in the child's environment: the compute runtime's persistent compiler cache off, and Mesa's
/// shader cache, which rusticl uses.
pub const BUILD_ENV: &[(&str, &str)] =
    &[("NEO_CACHE_PERSISTENT", "0"), ("MESA_SHADER_CACHE_DISABLE", "true")];
/// Largest child output kept.
const OUTPUT_MAX: Bytes = Bytes::kib(256);
/// The line the child ends a complete report with.
const END: &str = "end";
/// The prefix of a device's last line.
const OUTCOME: &str = "    outcome: ";

/// The OpenCL compile child: loads the ICD loader and builds the kernel for every GPU device,
/// writing the report to `out`. Returns the exit code (0 whenever the report was written to the
/// end).
pub fn child_main(out: &mut dyn Write) -> i32 {
    match OpenCl::load() {
        Ok(opencl) => build_all(&opencl, out),
        Err(error) => line(out, &format!("loader: {LOADER} not loaded: {error}")),
    }
    line(out, END);
    0
}

/// Everything after the loader loaded.
fn build_all(opencl: &OpenCl, out: &mut dyn Write) {
    line(out, &format!("loader: {}", opencl.file().unwrap_or(LOADER)));
    let platforms = match opencl.platforms() {
        Ok(platforms) => platforms,
        Err(code) => return line(out, &format!("platforms: clGetPlatformIDs failed, {}", describe(code))),
    };
    for (p, platform) in platforms.into_iter().enumerate() {
        let name = opencl.platform_text(platform, PLATFORM_NAME).unwrap_or_default();
        line(out, &format!("\n[platform {p}] {name}"));
        build_platform(opencl, platform, p, out);
    }
}

/// The GPU devices of one platform.
fn build_platform(opencl: &OpenCl, platform: Platform, p: usize, out: &mut dyn Write) {
    match opencl.devices_of_type(platform, DEVICE_TYPE_GPU) {
        Ok(devices) => {
            for (d, device) in devices.into_iter().enumerate() {
                let name = opencl.device_text(device, DEVICE_NAME).unwrap_or_default();
                line(out, &format!("  [device {p}.{d}] {name}"));
                if let Ok(bytes) = opencl.device_bytes(device, DEVICE_PCI_BUS_INFO) {
                    line(out, &format!("    PCI: {}", pci_bus_info(&bytes)));
                }
                let outcome = build_device(opencl, device, out);
                line(out, &format!("{OUTCOME}{outcome}"));
            }
        }
        // A platform without GPUs answers CL_DEVICE_NOT_FOUND.
        Err(-1) => line(out, "  no GPU devices"),
        Err(code) => line(out, &format!("  devices: clGetDeviceIDs failed, {}", describe(code))),
    }
}

/// `dddd:bb:dd.f` from a `cl_device_pci_bus_info_khr` (domain, bus, device, function).
#[must_use]
pub fn pci_bus_info(bytes: &[u8]) -> String {
    let field =
        |i: usize| bytes.get(i * 4..i * 4 + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_ne_bytes);
    format!("{:04x}:{:02x}:{:02x}.{:x}", field(0), field(1), field(2), field(3))
}

/// Builds the kernel for one device; the outcome line's text.
fn build_device(opencl: &OpenCl, device: Device, out: &mut dyn Write) -> String {
    let context = match opencl.create_context(device) {
        Ok(context) => context,
        Err(code) => return failed(out, "clCreateContext", code, None),
    };
    let program = match context.create_program(probe_kernel::SOURCE) {
        Ok(program) => program,
        Err(code) => return failed(out, "clCreateProgramWithSource", code, None),
    };
    let started = Instant::now();
    let result = program.build(c"");
    let elapsed = started.elapsed().as_millis();
    let log = program.build_log();
    let first = match &log {
        Ok(log) => {
            let lines: Vec<&str> = log.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
            for text in &lines {
                line(out, &format!("    build log: {text}"));
            }
            lines.first().map(|first| (*first).to_owned())
        }
        Err(code) => {
            line(out, &format!("    build log: clGetProgramBuildInfo failed, {}", describe(*code)));
            None
        }
    };
    line(out, &format!("    build time: {elapsed} ms"));
    if result != 0 {
        return failed(out, "clBuildProgram", result, first.as_deref());
    }
    let binary = program
        .binary_size()
        .map_or_else(|code| format!("unknown ({})", describe(code)), |size| Bytes(size).human());
    line(out, &format!("    binary: {binary}"));
    match program.create_kernel(probe_kernel::NAME) {
        Ok(_kernel) => format!("built in {elapsed} ms, binary {binary}, kernel created"),
        Err(code) => failed(out, "clCreateKernel(xe_bug_report_probe)", code, None),
    }
}

/// Writes the failed call and returns the outcome text, with the first build log line.
fn failed(out: &mut dyn Write, call: &str, code: i32, log: Option<&str>) -> String {
    line(out, &format!("    {call}: failed, {}", describe(code)));
    let log = log.map_or_else(String::new, |first| format!("; build log: {first}"));
    format!("{call} returned {}{log}", describe(code))
}

/// The `result:` lines from what the child wrote and how it ended: one per device, named by its
/// PCI address (or its place in the listing) and platform.
fn summary(output: &str, end: &ChildEnd, deadline: Duration) -> Vec<String> {
    if let Some(error) =
        output.lines().find_map(|l| l.strip_prefix("loader: ").filter(|l| l.contains(" not loaded: ")))
    {
        return vec![format!("loader {error}")];
    }
    if let Some(error) = output.lines().find_map(|l| l.strip_prefix("platforms: clGetPlatformIDs failed, ")) {
        return vec![format!("clGetPlatformIDs returned {error}")];
    }
    let mut devices: Vec<(String, Option<String>)> = Vec::new();
    let mut platform = "";
    for l in output.lines() {
        if let Some(rest) = l.strip_prefix("[platform ") {
            platform = rest.split_once("] ").map_or("", |(_, name)| name);
        } else if let Some(rest) = l.strip_prefix("  [device ") {
            let id = rest.split_once(']').map_or(rest, |(id, _)| id);
            devices.push((format!("device {id} on {platform}"), None));
        } else if let Some(pci) = l.strip_prefix("    PCI: ")
            && let Some((label, _)) = devices.last_mut()
        {
            *label = format!("{pci} on {platform}");
        } else if let Some(outcome) = l.strip_prefix(OUTCOME)
            && let Some((_, slot)) = devices.last_mut()
        {
            *slot = Some(outcome.to_owned());
        }
    }
    let mut lines: Vec<String> = devices
        .into_iter()
        .map(|(label, outcome)| format!("{label}: {}", outcome.unwrap_or_else(|| "not finished".to_owned())))
        .collect();
    match end {
        ChildEnd::Killed => lines.push(format!("killed at the {} s deadline", deadline.as_secs())),
        ChildEnd::Ended(reason) => lines.push(format!("the child ended before finishing: {reason}")),
        ChildEnd::Finished if lines.is_empty() => lines.push("no GPU devices".to_owned()),
        ChildEnd::Finished => {}
    }
    lines
}

/// The text of `tools/opencl-build.txt` from the child's output.
#[must_use]
pub fn format_report(output: &str, end: &ChildEnd, deadline: Duration, truncated: bool) -> String {
    let mut text = format!(
        "OpenCL compile check: each GPU's OpenCL driver builds a small kernel from OpenCL C source and \
         creates it; nothing runs on a device. The compiler caches are off, so the compilers run. \
         In a child process killed after {} s.\n\n",
        deadline.as_secs()
    );
    for l in summary(output, end, deadline) {
        let _ = writeln!(text, "result: {l}");
    }
    text.push('\n');
    for l in output.lines().filter(|l| *l != END && !l.starts_with(OUTCOME)) {
        let _ = writeln!(text, "{l}");
    }
    if truncated {
        let _ = writeln!(text, "(output cut at {})", OUTPUT_MAX.human());
    }
    text
}

/// Runs `argv` as the OpenCL compile child with `deadline` and [`BUILD_ENV`], and turns what it
/// printed into the report.
#[must_use]
pub fn build_with(rel_path: &str, argv: &[String], deadline: Duration) -> Produced {
    let result = run_child_with_env(argv, BUILD_ENV, deadline, OUTPUT_MAX);
    if matches!(result.outcome, ChildOutcome::NotFound | ChildOutcome::SpawnFailed(_))
        && let ChildEnd::Ended(reason) = child_end(&result.outcome, false)
    {
        return Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Failed,
            reason: format!("the OpenCL compile child: {reason}"),
            ..Produced::default()
        };
    }
    let output = String::from_utf8_lossy(&result.output);
    let end = child_end(&result.outcome, output.lines().any(|l| l == END));
    Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Collected,
        data: format_report(&output, &end, deadline, result.truncated).into_bytes(),
        reason: String::new(),
        via: format!("xe-bug-report {CHILD_ARG} ({LOADER})"),
    }
}

/// The `tools/opencl-build.txt` source: runs this executable as the OpenCL compile child.
#[must_use]
pub fn opencl_build(rel_path: &str) -> Vec<Produced> {
    let Some(executable) = self_executable_path() else {
        return vec![Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Failed,
            reason: "cannot locate the xe-bug-report executable to run the OpenCL compile check".to_owned(),
            ..Produced::default()
        }];
    };
    vec![build_with(
        rel_path,
        &[executable.to_string_lossy().into_owned(), CHILD_ARG.to_owned()],
        CHILD_DEADLINE,
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "opencl_build_tests.rs"]
mod tests;
