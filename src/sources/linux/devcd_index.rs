// SPDX-License-Identifier: MIT
//! The index of the device coredumps of one device: which the kernel still holds, when each was
//! created and which were created this boot and are gone.
//!
//! The kernel keeps one coredump per failing device and deletes it after a timeout, or when it is
//! released (`dev_coredumpm_timeout` in `drivers/base/devcoredump.c`), so a dump that was taken
//! earlier this boot may no longer be there. `xe` logs "Xe device coredump has been created" when
//! it takes one (`drivers/gpu/drm/xe/xe_devcoredump.c`); i915 saves its error state without a
//! devcoredump and logs a different line, so only `xe` is indexed here.

use std::fmt::Write as _;
use std::time::Duration;

use crate::pci::PciAddress;
use crate::sys::unix::Clocks;
use crate::timefmt::{from_epoch, utc_iso8601};
use crate::units::Bytes;

/// What `xe` logs after `<driver> <address>:` when it has taken a coredump.
const CREATED_MESSAGE: &str = "[drm] Xe device coredump has been created";
/// The line of an `xe` dump header that carries the wall-clock time of the snapshot.
const SNAPSHOT_KEY: &str = "Snapshot time:";
/// The part of a dump searched for the header: `xe` writes the time within the first lines.
pub const HEADER_BYTES: usize = 4096;

/// The gap between the boot and monotonic clocks that counts as a suspend; the two reads are
/// taken one after the other, so they differ by a few microseconds on a host that never slept.
const SUSPEND_MIN: Duration = Duration::from_secs(1);

/// A coredump the kernel holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Present {
    /// The class entry, e.g. `devcd3`.
    pub name: String,
    /// Bytes read, None when the entry could not be read.
    pub size: Option<u64>,
    /// The read stopped at the size cap.
    pub truncated: bool,
    /// The snapshot time from the dump's own header, since the epoch.
    pub snapshot: Option<Duration>,
}

/// The printk stamps of the "created" lines of `bdf` in kernel log `text`, oldest first.
#[must_use]
pub fn created_stamps(text: &str, bdf: &PciAddress) -> Vec<Duration> {
    let needle = format!(" {bdf}: {CREATED_MESSAGE}");
    text.lines()
        .filter(|line| line.contains(&needle))
        .filter_map(|line| {
            let rest = line.trim_start().strip_prefix('[')?;
            let (stamp, _) = rest.split_once(']')?;
            let (secs, micros) = stamp.trim().split_once('.')?;
            // The kernel prints exactly six digits.
            if micros.len() != 6 || !micros.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Duration::from_secs(secs.parse().ok()?).checked_add(Duration::from_micros(micros.parse().ok()?))
        })
        .collect()
}

/// The snapshot time of the dump that starts with `head` (`Snapshot time: <secs>.<nanos>`).
#[must_use]
pub fn snapshot_time(head: &[u8]) -> Option<Duration> {
    let head = &head[..head.len().min(HEADER_BYTES)];
    String::from_utf8_lossy(head).lines().find_map(|line| {
        let (secs, nanos) = line.strip_prefix(SNAPSHOT_KEY)?.trim().split_once('.')?;
        let nanos = nanos.get(..nanos.len().min(9))?;
        let scale = 10u32.checked_pow(9 - u32::try_from(nanos.len()).ok()?)?;
        Some(Duration::new(secs.parse().ok()?, nanos.parse::<u32>().ok()?.checked_mul(scale)?))
    })
}

/// How long ago, in words: "40 s", "12 min", "3 h 5 min", "2 d 4 h".
fn describe_age(age: Duration) -> String {
    let secs = age.as_secs();
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs / 60),
        3600..86_400 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} d {} h", secs / 86_400, secs % 86_400 / 3600),
    }
}

/// `when` (since the epoch) as "<UTC time> (<age> ago)".
fn describe_time(when: Duration, now: Duration) -> String {
    format!("{} ({} ago)", utc_iso8601(from_epoch(when)), describe_age(now.saturating_sub(when)))
}

/// The wall-clock time of a printk stamp. The stamp counts from boot without the time suspended,
/// so after a suspend this is later than the real time by at most the time suspended.
fn wall_time(stamp: Duration, clocks: &Clocks) -> Option<Duration> {
    clocks.realtime.checked_sub(clocks.monotonic.checked_sub(stamp)?)
}

/// The text of `devcoredump-index.txt`.
///
/// `created` are the printk stamps of the "created" lines of this boot, oldest first; None when
/// the kernel log could not be read. The newest created lines belong to the present dumps in
/// order, since the kernel holds one dump per device: the others are not present. A "created" line
/// is logged before the dump is registered, and the kernel drops a dump when devcoredump is
/// `disabled` or the device already has one, so such a line is not always an expired dump.
#[must_use]
pub fn index_text(
    present: &[Present],
    created: Option<&[Duration]>,
    clocks: &Clocks,
    disabled: bool,
) -> String {
    let now = clocks.realtime;
    let mut from_log = false;
    let created_all = created.unwrap_or_default();
    let matched = created_all.len().min(present.len());
    let (gone, stamps) = created_all.split_at(created_all.len() - matched);
    let mut text = if created.is_some() {
        format!(
            "result: {} device coredumps present, {} created this boot and no longer present\n",
            present.len(),
            gone.len()
        )
    } else {
        format!(
            "result: {} device coredumps present, kernel log not readable so dumps created and gone are \
             not counted\n",
            present.len()
        )
    };
    for (index, dump) in present.iter().enumerate() {
        let size = match (dump.size, dump.truncated) {
            (Some(n), true) => format!("at least {}", Bytes(n).human()),
            (Some(n), false) => Bytes(n).human(),
            (None, _) => "unreadable".to_owned(),
        };
        let slot = (index + matched).checked_sub(present.len()).and_then(|i| stamps.get(i));
        let created = match (dump.snapshot, slot) {
            (Some(when), _) => format!("created {} per the dump header", describe_time(when, now)),
            (None, Some(&stamp)) => wall_time(stamp, clocks).map_or_else(
                || "creation time unknown".to_owned(),
                |when| {
                    from_log = true;
                    format!("created {} per the kernel log", describe_time(when, now))
                },
            ),
            (None, None) if created.is_none() => "creation time unknown (kernel log not readable)".to_owned(),
            (None, None) => "no matching kernel log line, creation time unknown".to_owned(),
        };
        let _ = writeln!(text, "{}: {size}, {created}", dump.name);
    }
    for &stamp in gone {
        let when = wall_time(stamp, clocks).map_or_else(
            || "at an unknown time".to_owned(),
            |when| {
                from_log = true;
                describe_time(when, now)
            },
        );
        let _ = writeln!(text, "created {when}, not present (expired, released, or not kept)");
    }
    if disabled {
        text.push_str(
            "note: devcoredump is disabled (/sys/class/devcoredump/disabled), so the kernel keeps no dumps\n",
        );
    }
    if from_log && clocks.boottime.saturating_sub(clocks.monotonic) >= SUSPEND_MIN {
        let _ = writeln!(
            text,
            "note: the kernel log stamps do not count the {} s the host was suspended this boot; times \
             taken from them may be later than real",
            clocks.boottime.saturating_sub(clocks.monotonic).as_secs()
        );
    }
    text
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "devcd_index_tests.rs"]
mod tests;
