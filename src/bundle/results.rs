// SPDX-License-Identifier: MIT
//! The answers of the check sources in one place. Each check file (the Level Zero enumeration,
//! metrics and compile checks, the OpenCL checks, the probe, the display session, the activity
//! sample, ...) starts with a block of `result:` lines that say what it found; the writer gathers
//! them, after redaction, into `results.txt` and the report printed after a bundle, so a reader
//! sees which check failed before opening any file.

use std::fmt::Write as _;

/// The archive entry of the gathered results.
pub const RESULTS_NAME: &str = "results.txt";
/// How far into a file its `result:` block may start: the check files put it after a short
/// introduction, and a tool's own output that happens to have such a line further down is not a
/// check.
const HEAD_LINES: usize = 64;
/// The prefix of a result line.
const PREFIX: &str = "result: ";
/// Longest result line printed in the report, in characters; `results.txt` keeps them whole.
const SHOWN_MAX: usize = 160;

/// The result lines of one check file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckResults {
    /// The archive entry.
    pub path: String,
    /// The lines without their `result: ` prefix.
    pub lines: Vec<String>,
}

/// The first block of consecutive `result:` lines within the first [`HEAD_LINES`] lines of `data`,
/// without the prefix; empty when there is none or `data` is not UTF-8 text.
#[must_use]
pub fn result_lines(data: &[u8]) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(data) else {
        return Vec::new();
    };
    text.lines()
        .take(HEAD_LINES)
        .skip_while(|line| !line.starts_with(PREFIX))
        .map_while(|line| line.strip_prefix(PREFIX))
        .map(|line| line.trim_end().to_owned())
        .collect()
}

/// Adds the results of the entry `path` to `found` when it has any.
pub fn gather(path: &str, data: &[u8], found: &mut Vec<CheckResults>) {
    let lines = result_lines(data);
    if !lines.is_empty() {
        found.push(CheckResults { path: path.to_owned(), lines });
    }
}

/// The text of `results.txt`: one block per check file, in bundle order.
#[must_use]
pub fn results_text(found: &[CheckResults]) -> String {
    let mut text = "Check results: the result lines at the top of each check file, in bundle order. The \
                    file named before each block has the details.\n"
        .to_owned();
    if found.is_empty() {
        text.push_str("\n(no check file in this bundle has results)\n");
    }
    for check in found {
        let _ = writeln!(text, "\n{}", check.path);
        for line in &check.lines {
            let _ = writeln!(text, "  {line}");
        }
    }
    text
}

/// The report's lines: `  <path>: <result>`, each cut at [`SHOWN_MAX`] characters.
#[must_use]
pub fn report_lines(found: &[CheckResults]) -> Vec<String> {
    found
        .iter()
        .flat_map(|check| {
            check.lines.iter().map(|line| {
                let full = format!("  {}: {line}", check.path);
                if full.chars().count() > SHOWN_MAX {
                    let cut: String = full.chars().take(SHOWN_MAX - 3).collect();
                    format!("{cut}...")
                } else {
                    full
                }
            })
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "results_tests.rs"]
mod tests;
