// SPDX-License-Identifier: MIT
//! The GPU lines of a Linux kernel log: which lines are GPU errors and firmware lines, and a short
//! file to read first, derived from the kernel log that was already collected: the GPU firmware
//! lines and the first and last GPU errors with a little context. Plain text functions, used by the
//! Linux kernel log sources and by the timeline.
//!
//! A noisy boot can push the first error out of a tail-limited log, and the log itself is megabytes
//! of USB, network and storage lines. The extract keeps the lines a GPU triage starts from. It is
//! one linear pass over the log with fixed limits, so its cost and size do not depend on how noisy
//! the log is.

/// Most firmware and load-status lines kept.
pub const FIRMWARE_LINES_MAX: usize = 200;
/// Most error matches kept from the start of the log.
pub const FIRST_MATCHES: usize = 200;
/// Most error matches kept from the end of the log.
pub const LAST_MATCHES: usize = 200;
/// Lines shown after each error match.
pub const CONTEXT_AFTER: usize = 2;
/// Longest line shown, in characters.
pub const LINE_MAX_CHARS: usize = 400;
/// Largest extract, in bytes.
pub const EXTRACT_MAX_BYTES: usize = 256 * 1024;

/// Substrings (lower case) that mark a line about GPU firmware, its load status or its features.
const FIRMWARE_MARKERS: &[&str] = &[
    "using guc firmware",
    "using huc firmware",
    "dmc firmware",
    "gsc",
    "late bind",
    "late_bind",
    "latebind",
    "pxp",
];
/// Words (lower case) that, together with "firmware", mark a load problem.
const FIRMWARE_PROBLEM_WORDS: &[&str] = &["load", "fail", "error", "not found", "missing"];
/// Substrings (lower case) that mark a kernel-wide failure, kept whichever device it is about: a
/// GPU hang often shows first as a hung task or an oops elsewhere.
const FATAL_MARKERS: &[&str] = &["oops:", "call trace", "hung task", "machine check"];
/// Substrings (lower case) that mark an error or a warning; kept only for GPU lines.
const ERROR_MARKERS: &[&str] =
    &["sigid=", "*error*", "warning:", "wedged", "gt reset", "timeout", "timed out"];
/// Words (lower case) that mark an error only as a whole word: `bug:` would match `debug:`.
const ERROR_BOUNDED: &[&str] = &["bug:"];
/// Subsystems that log routinely at boot: a line about one counts only when it also names a problem.
const NOISY_SUBSYSTEMS: &[&str] = &["dmar", "iommu", "mei", "pmt", "aer"];
/// Of those, the ones kept for any device: an IOMMU fault line rarely names the device, and the
/// line that does may be the next one.
const ANY_DEVICE_SUBSYSTEMS: &[&str] = &["dmar", "iommu"];
/// Substrings (lower case) that tie a line to the GPU stack: the drivers, DRM, the GPU firmware
/// and the management engine and telemetry parts of the GPU.
const GPU_MARKERS: &[&str] = &[
    "i915",
    "[drm",
    "drm:",
    "drm/",
    "guc",
    "huc",
    "dmc",
    "gsc",
    "late bind",
    "late_bind",
    "mei_gsc",
    "mei_pxp",
    "intel_pmt",
    "intel_vsec",
    "xe_",
    "/xe/",
];
/// Words (lower case) that name a problem.
const TROUBLE_WORDS: &[&str] =
    &["fail", "error", "timeout", "timed out", "unable", "cannot", "denied", "reset", "wedged"];
/// Substrings that mark a GPU error only in exactly this case (short upper-case tokens).
const ERROR_TOKENS_EXACT: &[&str] = &["TDR"];

/// Whether `word` occurs in `line` bounded by anything but letters and digits.
fn contains_word(line: &str, word: &str) -> bool {
    let bytes = line.as_bytes();
    line.match_indices(word).any(|(at, _)| {
        let before = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
        let after = bytes.get(at + word.len()).is_none_or(|b| !b.is_ascii_alphanumeric());
        before && after
    })
}

/// The PCI addresses a line may name to count as a GPU line.
///
/// They are each GPU and its upstream bridges, in the full (`0000:03:00.0`) and the short
/// (`03:00.0`) form, lower case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    addresses: Vec<String>,
}

impl Scope {
    /// The scope of the given addresses (`dddd:bb:dd.f`).
    pub fn new<S: AsRef<str>>(addresses: &[S]) -> Self {
        let mut out = Vec::new();
        for address in addresses {
            let full = address.as_ref().to_ascii_lowercase();
            if let Some((_, short)) = full.split_once(':').filter(|(domain, _)| domain.len() == 4) {
                out.push(short.to_owned());
            }
            out.push(full);
        }
        out.sort();
        out.dedup();
        Self { addresses: out }
    }

    /// Whether `lower` (a lower-case line) is about the GPU stack: a GPU driver, DRM or GPU
    /// firmware word, the `xe` driver name as a word, or one of the addresses.
    fn covers(&self, lower: &str) -> bool {
        GPU_MARKERS.iter().any(|m| lower.contains(m))
            || contains_word(lower, "xe")
            || self.addresses.iter().any(|a| contains_word(lower, a))
    }
}

/// Whether a log line is about GPU firmware or its load status. Firmware lines of other devices
/// (Wi-Fi, Bluetooth, ACPI power resources named `PXP`) are left out.
#[must_use]
pub fn is_firmware_line(line: &str, scope: &Scope) -> bool {
    let lower = line.to_ascii_lowercase();
    (FIRMWARE_MARKERS.iter().any(|m| lower.contains(m))
        || (lower.contains("firmware") && FIRMWARE_PROBLEM_WORDS.iter().any(|w| lower.contains(w))))
        && scope.covers(&lower)
}

/// Whether a log line reports an error, a warning, a hang or a reset of the GPU stack, or a
/// kernel-wide failure.
///
/// The IOMMU, management engine and telemetry drivers log a dozen routine lines
/// per boot, so theirs count only with a problem word; errors and warnings of other devices do not
/// count.
#[must_use]
pub fn is_error_line(line: &str, scope: &Scope) -> bool {
    let lower = line.to_ascii_lowercase();
    if FATAL_MARKERS.iter().any(|m| lower.contains(m))
        || ERROR_BOUNDED.iter().any(|w| contains_word(&lower, w))
        || line.contains("RIP:")
    {
        return true;
    }
    // `fault` as a word: the routine "Default domain type" does not count.
    let troubled = contains_word(&lower, "fault") || TROUBLE_WORDS.iter().any(|w| lower.contains(w));
    if troubled && ANY_DEVICE_SUBSYSTEMS.iter().any(|w| contains_word(&lower, w)) {
        return true;
    }
    let error = ERROR_MARKERS.iter().any(|m| lower.contains(m))
        || ERROR_TOKENS_EXACT.iter().any(|t| line.contains(t))
        || (troubled && NOISY_SUBSYSTEMS.iter().any(|w| contains_word(&lower, w)));
    error && scope.covers(&lower)
}

/// A line cut to [`LINE_MAX_CHARS`] characters.
pub(super) fn shorten(line: &str) -> String {
    match line.char_indices().nth(LINE_MAX_CHARS) {
        Some((at, _)) => format!("{} ...", &line[..at]),
        None => line.to_owned(),
    }
}

/// The index ranges (start inclusive, end exclusive) to show: each selected match with its context,
/// overlapping or touching ranges merged.
fn context_ranges(matches: &[usize], total: usize) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &at in matches {
        let range = (at, (at + 1 + CONTEXT_AFTER).min(total));
        match ranges.last_mut() {
            Some(last) if range.0 <= last.1 => last.1 = last.1.max(range.1),
            _ => ranges.push(range),
        }
    }
    ranges
}

/// Appends `line` and its newline unless that would pass the size limit; false when it did not fit.
fn push_line(out: &mut String, line: &str) -> bool {
    if out.len() + line.len() + 1 > EXTRACT_MAX_BYTES {
        return false;
    }
    out.push_str(line);
    out.push('\n');
    true
}

/// The extract of `log`, the text of a kernel log with one message per line. `origin` names the
/// log in the header, `log_cut` says that the log itself was cut short by a size limit and `scope`
/// holds the addresses of the GPUs and their bridges.
#[must_use]
pub fn extract_kernel_log(log: &str, origin: &str, log_cut: bool, scope: &Scope) -> String {
    let lines: Vec<&str> = log.lines().collect();
    let mut out = String::new();
    push_line(
        &mut out,
        &format!(
            "# extract of {origin}: {} lines in the log{}",
            lines.len(),
            if log_cut { " (the log was cut at its size limit)" } else { "" }
        ),
    );

    push_line(
        &mut out,
        "# lines of the GPU drivers, GPU firmware, the GPUs' PCI addresses and their bridges; \
         kernel-wide oopses, hung tasks, machine checks and IOMMU faults are kept for any device",
    );
    let firmware: Vec<usize> = (0..lines.len()).filter(|&i| is_firmware_line(lines[i], scope)).collect();
    push_line(
        &mut out,
        &format!(
            "\n# firmware and load status: {} lines{}",
            firmware.len(),
            if firmware.len() > FIRMWARE_LINES_MAX {
                format!(", the first {FIRMWARE_LINES_MAX} shown")
            } else {
                String::new()
            }
        ),
    );
    for &at in firmware.iter().take(FIRMWARE_LINES_MAX) {
        push_line(&mut out, &shorten(lines[at]));
    }

    let errors: Vec<usize> = (0..lines.len()).filter(|&i| is_error_line(lines[i], scope)).collect();
    let shown = if errors.len() > FIRST_MATCHES + LAST_MATCHES {
        let mut picked = errors[..FIRST_MATCHES].to_vec();
        picked.extend_from_slice(&errors[errors.len() - LAST_MATCHES..]);
        picked
    } else {
        errors.clone()
    };
    let omitted = errors.len() - shown.len();
    push_line(
        &mut out,
        &format!(
            "\n# errors, warnings, hangs and resets: {} matching lines{}",
            errors.len(),
            if omitted > 0 {
                format!(", the first {FIRST_MATCHES} and the last {LAST_MATCHES} shown")
            } else {
                String::new()
            }
        ),
    );
    // One pass over all shown matches, so context shared by neighbours is printed once. The note about
    // the omitted matches goes where the first group ends.
    let first_group = shown.len().min(FIRST_MATCHES);
    let first_group_last = first_group.checked_sub(1).map(|i| shown[i]);
    let mut noted = omitted == 0;
    let mut previous_end = None;
    for (start, end) in context_ranges(&shown, lines.len()) {
        let after_gap = first_group_last.is_some_and(|last| start > last);
        if !noted && after_gap {
            if !push_line(&mut out, &format!("# ... {omitted} matching lines omitted ...")) {
                return out;
            }
            noted = true;
        } else if previous_end.is_some_and(|p| p != start) && !push_line(&mut out, "--") {
            return out;
        }
        for line in &lines[start..end] {
            if !push_line(&mut out, &shorten(line)) {
                push_line(&mut out, "# extract size limit reached");
                return out;
            }
        }
        previous_end = Some(end);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "kernel_log_tests.rs"]
mod tests;
