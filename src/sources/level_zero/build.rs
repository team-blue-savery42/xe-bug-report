// SPDX-License-Identifier: MIT
//! `tools/level-zero-build.txt`: whether the graphics compiler builds a kernel for each device.
//!
//! The version lists say which compiler is installed, not whether it works: a compiler that does
//! not know the device, a broken `libigc` or a front end that fails to load shows up only when a
//! module is built. The child builds the SPIR-V form of [`probe_kernel`] for every device with
//! `zeModuleCreate`, records how long it took, the build log and the size of the native binary
//! the compiler produced, and creates the kernel from the module. Nothing runs on the device.
//!
//! The runtime's compiler cache is switched off in the child ([`BUILD_ENV`]); a cached module
//! would be loaded without running the compiler. Like [`super::info`], whose line protocol it
//! uses, the check runs in a child process killed with its process group at [`CHILD_DEADLINE`].

use std::fmt::Write as _;
use std::io::Write;
use std::time::{Duration, Instant};

use crate::bundle::source::Produced;
use crate::sources::probe_kernel;
use crate::sys::level_zero::{Device, Driver, LOADER, LevelZero, ZE_RESULT_SUCCESS};
use crate::units::Bytes;

use super::info::{
    Emitter, Entry, InfoReport, LOADER_SECTION, child_protocol, describe_call, each_device, format_body,
    format_log, init_gpu, pci_address, unfinished,
};
use super::{ChildEnd, ChildSource};

/// The argument that makes the executable run the compile child instead of a collection.
pub const CHILD_ARG: &str = "--level-zero-build-child";
/// How long the child may run before it is killed with its process group: loading the compiler
/// and building takes about a second per device.
pub const CHILD_DEADLINE: Duration = Duration::from_secs(30);
/// Time the source gets: the child's deadline, the kill and reap, and starting it.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CHILD_DEADLINE.as_secs() + 10);
/// Largest child output kept.
const OUTPUT_MAX: Bytes = Bytes::kib(256);
/// The compile child as a source.
const COMPILE: ChildSource = ChildSource {
    name: "compile",
    task: "compile check",
    arg: CHILD_ARG,
    env: BUILD_ENV,
    output_max: OUTPUT_MAX,
};
/// Set in the child's environment: the compute runtime's persistent compiler cache off.
pub const BUILD_ENV: &[(&str, &str)] = &[("NEO_CACHE_PERSISTENT", "0")];
/// The calls of a device's check, in the order the child makes them.
const CALLS: &[&str] = &["zeContextCreate", "zeModuleCreate", "zeModuleGetNativeBinary", KERNEL_CREATE];
/// The kernel creation call as the protocol names it.
const KERNEL_CREATE: &str = "zeKernelCreate(xe_bug_report_probe)";
/// The facts of a device's check.
const BUILD_TIME: &str = "build time";
const BUILD_LOG: &str = "build log";
const NATIVE_BINARY: &str = "native binary";

// ---- the child ----------------------------------------------------------------------------------

/// The compile child: loads Level Zero, then builds the kernel for every device of every driver,
/// and writes the protocol to `out`. Returns the exit code (0 whenever the protocol was written to
/// the end).
pub fn child_main(out: &mut dyn Write) -> i32 {
    child_protocol(out, |ze, emit| {
        if init_gpu(ze, emit) {
            each_device(ze, emit, build_device);
        }
    })
}

/// Builds the kernel for one device and creates it.
fn build_device(ze: &LevelZero, driver: Driver, device: Device, section: &str, emit: &mut Emitter<'_>) {
    emit.fact_or_call(section, "name", "zeDeviceGetProperties", ze.device_properties(device), |p| p.name);
    emit.fact_or_call(section, "PCI", "zeDevicePciGetPropertiesExt", ze.device_pci(device), |(a, _)| {
        pci_address(&a)
    });
    let context = match ze.create_context(driver) {
        Ok(context) => context,
        Err(code) => return emit.call(section, "zeContextCreate", code),
    };
    let started = Instant::now();
    let build = context.build_module(device, probe_kernel::SPIRV, c"");
    let elapsed = started.elapsed();
    emit.call(section, "zeModuleCreate", build.module.as_ref().err().copied().unwrap_or(ZE_RESULT_SUCCESS));
    emit.fact(section, BUILD_TIME, &format!("{} ms", elapsed.as_millis()));
    match build.log {
        Some(Ok(log)) => {
            for line in log.lines().map(str::trim_end).filter(|line| !line.is_empty()) {
                emit.fact(section, BUILD_LOG, line);
            }
        }
        Some(Err(code)) => emit.call(section, "zeModuleBuildLogGetString", code),
        None => {}
    }
    let Ok(module) = build.module else { return };
    emit.fact_or_call(
        section,
        NATIVE_BINARY,
        "zeModuleGetNativeBinary",
        module.native_binary_size(),
        |size| Bytes(size as u64).human(),
    );
    let kernel = module.create_kernel(probe_kernel::NAME);
    emit.call(section, KERNEL_CREATE, kernel.as_ref().err().copied().unwrap_or(ZE_RESULT_SUCCESS));
}

// ---- the parent ---------------------------------------------------------------------------------

/// The facts called `key` in `entries`, in order.
fn facts<'a>(entries: &'a [Entry], key: &'a str) -> impl Iterator<Item = &'a str> {
    entries.iter().filter_map(move |entry| match entry {
        Entry::Fact(k, value) if k == key => Some(value.as_str()),
        Entry::Fact(..) | Entry::Call(..) => None,
    })
}

/// One `result:` line for a device: the first failed call with the first line of the build log,
/// or what the build gave.
#[must_use]
pub fn device_line(name: &str, entries: &[Entry]) -> String {
    let label = facts(entries, "PCI").next().unwrap_or(name);
    let calls: Vec<(&str, u32)> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Call(function, code) if CALLS.contains(&function.as_str()) => {
                Some((function.as_str(), *code))
            }
            Entry::Call(..) | Entry::Fact(..) => None,
        })
        .collect();
    if let Some((function, code)) = calls.iter().find(|(_, code)| *code != ZE_RESULT_SUCCESS) {
        let log = facts(entries, BUILD_LOG)
            .next()
            .map_or_else(String::new, |first| format!("; build log: {first}"));
        return format!("{label}: {function} returned {}{log}", describe_call(*code));
    }
    if !calls.iter().any(|(function, _)| *function == KERNEL_CREATE) {
        return format!("{label}: not built");
    }
    let time = facts(entries, BUILD_TIME).next().unwrap_or("?");
    let binary = facts(entries, NATIVE_BINARY).next().unwrap_or("?");
    format!("{label}: built in {time}, native binary {binary}, kernel created")
}

/// The `result:` lines, without the prefix.
fn summary(report: &InfoReport, end: &ChildEnd, deadline: Duration) -> Vec<String> {
    if let Some(Err(error)) = &report.loader {
        return vec![format!("loader not found: {LOADER}: {error}")];
    }
    let mut lines: Vec<String> = ["zeInit(ZE_INIT_FLAG_GPU_ONLY)", "zeDriverGet"]
        .iter()
        .filter_map(|function| {
            let code = report.call(LOADER_SECTION, function).filter(|code| *code != ZE_RESULT_SUCCESS)?;
            Some(format!("error: {function} returned {}", describe_call(code)))
        })
        .collect();
    if lines.is_empty() {
        lines = report
            .sections
            .iter()
            .filter(|(name, _)| name.starts_with("device "))
            .map(|(name, entries)| device_line(name, entries))
            .collect();
    }
    lines.extend(unfinished(report, end, deadline));
    if lines.is_empty() {
        lines.push("no devices".to_owned());
    }
    lines
}

/// The text of `tools/level-zero-build.txt`.
#[must_use]
pub fn format_report(report: &InfoReport, end: &ChildEnd, deadline: Duration, truncated: bool) -> String {
    let mut text = format!(
        "Level Zero compile check: the graphics compiler builds a small SPIR-V kernel for each device \
         (zeModuleCreate) and the kernel is created from the module; nothing runs on the device. The \
         runtime's compiler cache is off, so the compiler runs. In a child process killed after {} s.\n\n",
        deadline.as_secs()
    );
    for line in summary(report, end, deadline) {
        let _ = writeln!(text, "result: {line}");
    }
    format_body(&mut text, report, end, deadline);
    format_log(&mut text, report, "other output", BUILD_ENV, truncated.then_some(OUTPUT_MAX));
    text
}

/// Runs `argv` as the compile child with `deadline` and [`BUILD_ENV`], and turns what it printed
/// into the report.
#[must_use]
pub fn build_with(rel_path: &str, argv: &[String], deadline: Duration) -> Produced {
    COMPILE.run(rel_path, argv, deadline, |report, end, truncated| {
        format_report(report, end, deadline, truncated)
    })
}

/// The `tools/level-zero-build.txt` source: runs this executable as the compile child.
#[must_use]
pub fn level_zero_build(rel_path: &str) -> Vec<Produced> {
    match COMPILE.self_argv(rel_path) {
        Ok(argv) => vec![build_with(rel_path, &argv, CHILD_DEADLINE)],
        Err(out) => vec![out],
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "build_tests.rs"]
mod tests;
