// SPDX-License-Identifier: MIT
//! The Level Zero views that run in a child process on Linux and Windows: the enumeration of
//! drivers, devices and Sysman state ([`info`]) and the metrics check ([`metrics`]), and what they
//! share with the Linux `--probe` fill: result names and how a child ended.

use crate::bundle::collect::crash_reason;
use crate::bundle::source::{Produced, Status};
use crate::procio::ChildOutcome;
use crate::sys::level_zero::{ZE_RESULT_SUCCESS, ZeResult};

pub mod info;
pub mod metrics;

/// The guard group of the Level Zero children: a driver stuck in one makes the next one wait on
/// the same state.
pub const GROUP: &str = "level-zero";

/// The `ZE_RESULT_*` name of a code, for the codes a probe can meet.
#[must_use]
pub fn result_name(code: ZeResult) -> Option<&'static str> {
    Some(match code {
        0 => "ZE_RESULT_SUCCESS",
        1 => "ZE_RESULT_NOT_READY",
        0x7000_0001 => "ZE_RESULT_ERROR_DEVICE_LOST",
        0x7000_0002 => "ZE_RESULT_ERROR_OUT_OF_HOST_MEMORY",
        0x7000_0003 => "ZE_RESULT_ERROR_OUT_OF_DEVICE_MEMORY",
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
