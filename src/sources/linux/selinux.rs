// SPDX-License-Identifier: MIT
//! SELinux denials of GPU access.
//!
//! On an enforcing system (RHEL and its rebuilds, Fedora) a confined service that opens a render
//! node or the GPU's management engine interface is denied without any GPU driver message; the
//! denial is only in the audit log.

use std::path::Path;

use crate::bundle::source::{Gate, Keep, Produced, ReadOutcome, Reader, Status};
use crate::units::Bytes;

use super::debugfs::{collected, needs_text, skipped};

/// The audit log `auditd` writes.
pub const AUDIT_LOG: &str = "/var/log/audit/audit.log";
/// How much of the end of the audit log is searched.
const AUDIT_TAIL: Bytes = Bytes::mib(16);
/// Most denials kept (the newest).
const DENIALS_MAX: usize = 200;
/// Words of a denial record that tie it to the GPU: the SELinux types and paths of the DRM and
/// management engine nodes.
const GPU_MARKERS: &[&str] =
    &["dri_device_t", "/dev/dri", "renderD", "name=\"dri\"", "name=\"card", "/dev/mei", "name=\"mei"];

/// The GPU-related AVC denials of an audit log, newest last, at most [`DENIALS_MAX`].
#[must_use]
pub fn gpu_denials(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| {
            line.contains("avc:") && line.contains("denied") && GPU_MARKERS.iter().any(|m| line.contains(m))
        })
        .collect();
    lines.drain(..lines.len().saturating_sub(DENIALS_MAX));
    lines
}

/// `system/selinux-denials.txt`: the GPU-related denials in the end of `audit_log`.
pub fn selinux_denials(reader: &dyn Reader, audit_log: &Path, rel_path: &str) -> Vec<Produced> {
    let read = reader.read(audit_log, AUDIT_TAIL, Keep::Tail);
    match read.outcome {
        ReadOutcome::Read => {}
        ReadOutcome::Missing => return vec![skipped(rel_path, "no audit log (auditd not running)")],
        ReadOutcome::Denied => return vec![skipped(rel_path, needs_text(Gate::Root))],
        ReadOutcome::Failed => {
            let mut out = skipped(rel_path, read.error);
            out.status = Status::Failed;
            return vec![out];
        }
    }
    let text = String::from_utf8_lossy(&read.data);
    let denials = gpu_denials(&text);
    let mut out = String::from(
        "# SELinux denials of GPU device access in the audit log (AVC records naming /dev/dri or /dev/mei)\n",
    );
    if denials.is_empty() {
        out.push_str("(none)\n");
    }
    for line in denials {
        out.push_str(line);
        out.push('\n');
    }
    vec![collected(rel_path, out, audit_log.to_string_lossy())]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "selinux_tests.rs"]
mod tests;
