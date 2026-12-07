// SPDX-License-Identifier: MIT
//! The firmware versions of a discrete GPU, as the GPU firmware tool reads them.
//!
//! These are the GSC firmware, the firmware data (FW-data) image and the option ROM (data and code)
//! of every device `igsc` lists: the first versions asked for in a firmware or survivability-mode
//! report, and none of them is visible in sysfs without the driver's cooperation.
//!
//! Only the read-only `list-devices` and `<image> version` subcommands are run; nothing is updated.
//! `igsc` talks to the management engine interface of the GPU (`/dev/mei*`), which only root can
//! open on most systems.

use std::fmt::Write as _;
use std::time::Duration;

use crate::bundle::source::Produced;
use crate::procio::{ChildOutcome, ChildResult, run_child};
use crate::units::Bytes;

use super::debugfs::collected;

/// The images whose version is read from each device, as `igsc` names them.
pub const IMAGES: &[&str] = &["fw", "fw-data", "oprom-data", "oprom-code"];
/// Wall-clock limit of each `igsc` call, in seconds.
const CHILD_SECS: u64 = 15;
/// Wall-clock limit of each `igsc` call.
const CHILD_TIMEOUT: Duration = Duration::from_secs(CHILD_SECS);
/// Most devices queried.
const DEVICES_MAX: usize = 8;
/// Time the source gets: the listing and every version query of [`DEVICES_MAX`] devices, plus
/// starting and stopping them.
pub const SOURCE_TIMEOUT: Duration =
    Duration::from_secs(CHILD_SECS * (1 + (IMAGES.len() * DEVICES_MAX) as u64) + 10);
/// Largest output kept of one call.
const OUTPUT_MAX: Bytes = Bytes::kib(64);

/// The device paths in `igsc list-devices` output, at most [`DEVICES_MAX`].
///
/// They are the quoted names of lines such as
/// `Device [1] '/dev/mei1': 8086:e20b 8086:1100 0000:03:00.00`.
#[must_use]
pub fn listed_devices(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let paths = text
        .lines()
        .filter_map(|line| line.split('\'').nth(1))
        .filter(|path| path.starts_with("/dev/") && !path.contains(char::is_whitespace));
    for path in paths {
        if out.len() < DEVICES_MAX && !out.iter().any(|seen| seen == path) {
            out.push(path.to_owned());
        }
    }
    out
}

/// One call's section: the command, how it ended and its output indented.
#[must_use]
pub fn format_call(command: &str, result: &ChildResult) -> String {
    let end = match &result.outcome {
        ChildOutcome::Exited(0) => String::new(),
        ChildOutcome::Exited(code) => format!(" (exit code {code})"),
        ChildOutcome::TimedOut => format!(" (did not finish within {} s)", CHILD_TIMEOUT.as_secs()),
        ChildOutcome::NotFound => " (igsc not installed)".to_owned(),
        ChildOutcome::SpawnFailed(error) => format!(" (could not start: {error})"),
    };
    let mut text = format!("{command}:{end}\n");
    for line in String::from_utf8_lossy(&result.output).lines().filter(|l| !l.trim().is_empty()) {
        let _ = writeln!(text, "  {line}");
    }
    text
}

/// Runs `igsc <subcommand>`; returns the command line as written in the report, and the result.
fn run(subcommand: &[&str]) -> (String, ChildResult) {
    let argv: Vec<String> =
        std::iter::once("igsc").chain(subcommand.iter().copied()).map(str::to_owned).collect();
    let result = run_child(&argv, CHILD_TIMEOUT, OUTPUT_MAX);
    (argv.join(" "), result)
}

/// The `system/igsc.txt` source.
#[must_use]
pub fn igsc_versions(rel_path: &str) -> Vec<Produced> {
    let (list_command, listing) = run(&["list-devices"]);
    let mut text = format_call(&list_command, &listing);
    let devices = if matches!(listing.outcome, ChildOutcome::Exited(0)) {
        listed_devices(&String::from_utf8_lossy(&listing.output))
    } else {
        Vec::new()
    };
    if devices.is_empty() {
        text.push_str("\n(no device to query)\n");
    }
    for device in &devices {
        let _ = writeln!(text, "\n== {device} ==");
        for image in IMAGES {
            let (command, result) = run(&[image, "version", "--device", device]);
            text.push_str(&format_call(&command, &result));
        }
    }
    vec![collected(
        rel_path,
        text,
        "igsc list-devices; igsc <fw|fw-data|oprom-data|oprom-code> version --device <dev>",
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "igsc_tests.rs"]
mod tests;
