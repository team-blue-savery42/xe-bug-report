// SPDX-License-Identifier: MIT
//! The Level Zero views that run in a child process on Linux and Windows: the enumeration of
//! drivers, devices and Sysman state ([`info`]), the metrics check ([`metrics`]) and the compile
//! check ([`build`]), how they run as sources ([`ChildSource`]), and what they share with the Linux
//! `--probe` fill: result names and how a child ended.

use std::time::Duration;

use crate::bundle::collect::crash_reason;
use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, run_child_with_env, self_executable_path};
use crate::sys::level_zero::{LOADER, ZE_RESULT_SUCCESS, ZeResult};
use crate::units::Bytes;

use info::{InfoReport, parse_report};

pub mod build;
pub mod info;
pub mod metrics;

/// The guard group of the Level Zero children: a driver stuck in one makes the next one wait on
/// the same state.
pub const GROUP: &str = "level-zero";

/// The `ZE_RESULT_*` name of a code, for the codes the children can meet.
#[must_use]
pub fn result_name(code: ZeResult) -> Option<&'static str> {
    Some(match code {
        0 => "ZE_RESULT_SUCCESS",
        1 => "ZE_RESULT_NOT_READY",
        0x7000_0001 => "ZE_RESULT_ERROR_DEVICE_LOST",
        0x7000_0002 => "ZE_RESULT_ERROR_OUT_OF_HOST_MEMORY",
        0x7000_0003 => "ZE_RESULT_ERROR_OUT_OF_DEVICE_MEMORY",
        0x7000_0004 => "ZE_RESULT_ERROR_MODULE_BUILD_FAILURE",
        0x7000_0005 => "ZE_RESULT_ERROR_MODULE_LINK_FAILURE",
        0x7000_0006 => "ZE_RESULT_ERROR_DEVICE_REQUIRES_RESET",
        0x7000_0007 => "ZE_RESULT_ERROR_DEVICE_IN_LOW_POWER_STATE",
        0x7001_0000 => "ZE_RESULT_ERROR_INSUFFICIENT_PERMISSIONS",
        0x7001_0001 => "ZE_RESULT_ERROR_NOT_AVAILABLE",
        0x7002_0000 => "ZE_RESULT_ERROR_DEPENDENCY_UNAVAILABLE",
        0x7800_0001 => "ZE_RESULT_ERROR_UNINITIALIZED",
        0x7800_0002 => "ZE_RESULT_ERROR_UNSUPPORTED_VERSION",
        0x7800_0003 => "ZE_RESULT_ERROR_UNSUPPORTED_FEATURE",
        0x7800_0004 => "ZE_RESULT_ERROR_INVALID_ARGUMENT",
        0x7800_0005 => "ZE_RESULT_ERROR_INVALID_NULL_HANDLE",
        0x7800_0006 => "ZE_RESULT_ERROR_HANDLE_OBJECT_IN_USE",
        0x7800_0007 => "ZE_RESULT_ERROR_INVALID_NULL_POINTER",
        0x7800_0008 => "ZE_RESULT_ERROR_INVALID_SIZE",
        0x7800_0009 => "ZE_RESULT_ERROR_UNSUPPORTED_SIZE",
        0x7800_000a => "ZE_RESULT_ERROR_UNSUPPORTED_ALIGNMENT",
        0x7800_000b => "ZE_RESULT_ERROR_INVALID_SYNCHRONIZATION_OBJECT",
        0x7800_000c => "ZE_RESULT_ERROR_INVALID_ENUMERATION",
        0x7800_000d => "ZE_RESULT_ERROR_UNSUPPORTED_ENUMERATION",
        0x7800_000f => "ZE_RESULT_ERROR_INVALID_NATIVE_BINARY",
        0x7800_0011 => "ZE_RESULT_ERROR_INVALID_KERNEL_NAME",
        0x7800_0020 => "ZE_RESULT_ERROR_SURVIVABILITY_MODE_DETECTED",
        0x7fff_fffe => "ZE_RESULT_ERROR_UNKNOWN",
        _ => return None,
    })
}

/// A result code as written: `ZE_RESULT_SUCCESS`, or `0x78000004 (ZE_RESULT_ERROR_INVALID_ARGUMENT)`
/// for a failure, or the bare hex value when the name is unknown.
#[must_use]
pub fn describe_result(code: ZeResult) -> String {
    match (code, result_name(code)) {
        (ZE_RESULT_SUCCESS, Some(name)) => name.to_owned(),
        (_, Some(name)) => format!("{code:#010x} ({name})"),
        (_, None) => format!("{code:#010x}"),
    }
}

/// How the child ended, as the parent saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildEnd {
    /// It wrote its last line (whatever it did after).
    Finished,
    /// It was killed at the deadline before finishing.
    Killed,
    /// It exited before finishing; the reason.
    Ended(String),
}

/// What became of the child, from its outcome and whether it wrote `end`.
#[must_use]
pub fn child_end(outcome: &ChildOutcome, ended: bool) -> ChildEnd {
    if ended {
        return ChildEnd::Finished;
    }
    match outcome {
        ChildOutcome::TimedOut => ChildEnd::Killed,
        ChildOutcome::Exited(code) => {
            ChildEnd::Ended(crash_reason(*code).unwrap_or_else(|| format!("exit code {code}")))
        }
        ChildOutcome::NotFound => ChildEnd::Ended("the executable was not found".to_owned()),
        ChildOutcome::SpawnFailed(error) => ChildEnd::Ended(format!("could not start: {error}")),
    }
}

/// A Level Zero child run as a source: this executable started with `arg`.
#[derive(Debug, Clone, Copy)]
struct ChildSource {
    /// The child's name in a failure: "the <name> child".
    name: &'static str,
    /// What the child does, in a failure: "to run the <task>".
    task: &'static str,
    arg: &'static str,
    /// Set in the child's environment.
    env: &'static [(&'static str, &'static str)],
    /// Largest output kept.
    output_max: Bytes,
}

impl ChildSource {
    /// The command line that runs this executable as the child, or the failed view when the
    /// executable cannot be located.
    fn self_argv(&self, rel_path: &str) -> Result<Vec<String>, Produced> {
        let Some(executable) = self_executable_path() else {
            let mut out = skipped(
                rel_path,
                format!("cannot locate the xe-bug-report executable to run the {}", self.task),
            );
            out.status = Status::Failed;
            return Err(out);
        };
        Ok(vec![executable.to_string_lossy().into_owned(), self.arg.to_owned()])
    }

    /// Runs `argv` as the child with `deadline` and turns what it printed into the view with
    /// `format`, given the parsed report, how the child ended and whether its output was cut. A
    /// child that could not start is a failed view.
    fn run(
        &self,
        rel_path: &str,
        argv: &[String],
        deadline: Duration,
        format: impl FnOnce(&InfoReport, &ChildEnd, bool) -> String,
    ) -> Produced {
        let result = run_child_with_env(argv, self.env, deadline, self.output_max);
        if matches!(result.outcome, ChildOutcome::NotFound | ChildOutcome::SpawnFailed(_))
            && let ChildEnd::Ended(reason) = child_end(&result.outcome, false)
        {
            let mut out = skipped(rel_path, format!("the {} child: {reason}", self.name));
            out.status = Status::Failed;
            return out;
        }
        let report = parse_report(&String::from_utf8_lossy(&result.output));
        let end = child_end(&result.outcome, report.ended);
        collected(
            rel_path,
            format(&report, &end, result.truncated),
            format!("xe-bug-report {} ({LOADER})", self.arg),
        )
    }
}

/// A view that was produced.
fn collected(rel_path: &str, data: String, via: String) -> Produced {
    Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Collected,
        data: data.into_bytes(),
        reason: String::new(),
        via,
    }
}

/// A view that was not produced, and why.
fn skipped(rel_path: &str, reason: impl Into<String>) -> Produced {
    Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Skipped,
        data: Vec::new(),
        reason: reason.into(),
        via: String::new(),
    }
}
