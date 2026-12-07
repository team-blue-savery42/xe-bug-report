// SPDX-License-Identifier: MIT
//! `ocloc --version` and `ocloc query`: the offline compiler's own record of its compute runtime
//! release and the NEO and IGC source revisions it was built from.
//!
//! Linux puts the report at the top of `system/gpu-runtime.txt`; Windows writes it to
//! `tools/ocloc-version.txt`. `ocloc query` works on both; `--version` exists only in newer
//! builds (the Linux packages from 2025 have it, the ocloc of oneAPI 2025.1 on Windows rejects it).

use std::fmt::Write as _;
use std::time::Duration;

use crate::bundle::source::{Keep, ReadOutcome};
use crate::procio::{ChildOutcome, ChildResult, PrivateTempDir, read_file_bounded, run_child, run_child_in};
use crate::units::Bytes;

/// The `ocloc query` options recorded: the release, and the NEO and IGC source revisions.
pub const QUERIES: &[&str] = &["OCL_DRIVER_VERSION", "NEO_REVISION", "IGC_REVISION"];
/// Wall-clock limit of each `ocloc` call.
pub const CHILD_TIMEOUT: Duration = Duration::from_secs(10);
/// Time the whole report gets: `--version` and each query at their limit, and some to spare.
pub const REPORT_TIMEOUT: Duration = Duration::from_secs(50);
/// Largest `ocloc` output kept.
const OUTPUT_MAX: Bytes = Bytes::kib(16);
/// Largest answer file of one `ocloc query`.
const ANSWER_MAX: Bytes = Bytes::kib(4);

/// The `ocloc --version` part of the report: the output, or why there is none.
#[must_use]
pub fn format_version(result: &ChildResult) -> String {
    let output = String::from_utf8_lossy(&result.output);
    let output = output.trim();
    let mut text = match &result.outcome {
        ChildOutcome::NotFound => return "ocloc --version: ocloc not installed\n".to_owned(),
        ChildOutcome::SpawnFailed(error) => return format!("ocloc --version: could not start: {error}\n"),
        ChildOutcome::TimedOut => {
            format!("ocloc --version: did not finish within {} s\n", CHILD_TIMEOUT.as_secs())
        }
        ChildOutcome::Exited(0) => "ocloc --version:\n".to_owned(),
        ChildOutcome::Exited(code) => format!("ocloc --version: exit code {code}\n"),
    };
    for line in output.lines() {
        let _ = writeln!(text, "  {line}");
    }
    text
}

/// The `ocloc query` part of the report: one line per query with its answer, or why there is none.
///
/// `answers` holds, per query, the answer file's text (`Ok`) or the reason (`Err`).
#[must_use]
pub fn format_queries(answers: &[(&str, Result<String, String>)]) -> String {
    let mut text = String::from("\nocloc query (the build's own record of its release and revisions):\n");
    for (query, answer) in answers {
        let value = match answer {
            Ok(value) => {
                // ocloc ends the answer with a NUL byte.
                let words: Vec<&str> =
                    value.split(|c: char| c == '\0' || c.is_whitespace()).filter(|w| !w.is_empty()).collect();
                if words.is_empty() {
                    "(empty: this build did not record it)".to_owned()
                } else {
                    words.join(" ")
                }
            }
            Err(reason) => reason.clone(),
        };
        let _ = writeln!(text, "  {query}: {value}");
    }
    text
}

/// Runs `ocloc query <option>` and returns its answer.
///
/// ocloc writes the answer into a file named after the option in its working directory, so it runs
/// in a private temporary directory and that file is read back; its standard output is the fallback.
fn query(option: &str) -> Result<String, String> {
    let dir = PrivateTempDir::create("xe-bug-report-ocloc-")
        .map_err(|error| format!("no temporary directory: {error}"))?;
    let argv = ["ocloc", "query", option].map(str::to_owned);
    let result = run_child_in(&argv, dir.path(), CHILD_TIMEOUT, OUTPUT_MAX);
    match result.outcome {
        ChildOutcome::Exited(0) => {}
        ChildOutcome::Exited(code) => return Err(format!("exit code {code}")),
        ChildOutcome::TimedOut => return Err(format!("did not finish within {} s", CHILD_TIMEOUT.as_secs())),
        ChildOutcome::NotFound => return Err("ocloc not installed".to_owned()),
        ChildOutcome::SpawnFailed(error) => return Err(format!("could not start: {error}")),
    }
    let answer = read_file_bounded(&dir.path().join(option), ANSWER_MAX, Keep::Head);
    match answer.outcome {
        ReadOutcome::Read => Ok(String::from_utf8_lossy(&answer.data).into_owned()),
        ReadOutcome::Missing => Ok(String::from_utf8_lossy(&result.output).into_owned()),
        ReadOutcome::Denied | ReadOutcome::Failed => Err(format!("the answer file: {}", answer.error)),
    }
}

/// The report: `ocloc --version`, then each of [`QUERIES`] unless ocloc is not installed.
#[must_use]
pub fn report() -> String {
    let version = run_child(&["ocloc".to_owned(), "--version".to_owned()], CHILD_TIMEOUT, OUTPUT_MAX);
    let mut text = format_version(&version);
    // Without ocloc the queries would only repeat "not installed".
    if !matches!(version.outcome, ChildOutcome::NotFound) {
        let answers: Vec<(&str, Result<String, String>)> =
            QUERIES.iter().map(|&option| (option, query(option))).collect();
        text.push_str(&format_queries(&answers));
    }
    text
}

/// What the report runs, for the manifest's `via`.
#[must_use]
pub fn via() -> String {
    format!("ocloc --version; ocloc query {}", QUERIES.join(", "))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "ocloc_tests.rs"]
mod tests;
