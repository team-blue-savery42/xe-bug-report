// SPDX-License-Identifier: MIT
//! `system/wsl.txt` on Windows: WSL as the host sees it. `wsl.exe --version` names the WSL
//! package and the Direct3D and `DXCore` libraries it maps into the guest for `/dev/dxg`;
//! `--status` gives the default version; `--list --verbose` lists the distributions with their
//! state and WSL version (WSL 1 has no GPU path). None of these start a distribution.
//!
//! `wsl.exe` writes UTF-16LE to a pipe unless `WSL_UTF8=1` is set, which older builds ignore, so
//! output with NUL bytes between ASCII characters is decoded as UTF-16LE.

use std::fmt::Write as _;
use std::time::Duration;

use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, run_child_with_env};
use crate::units::Bytes;

/// Wall-clock limit of one `wsl.exe` call.
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// Time the source gets: three calls.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() * 3 + 5);
/// Largest output kept per call.
const OUTPUT_MAX: Bytes = Bytes::kib(64);
/// Asks for UTF-8 output.
const ENV: &[(&str, &str)] = &[("WSL_UTF8", "1")];
/// The calls, in order.
const CALLS: [&[&str]; 3] = [&["--version"], &["--status"], &["--list", "--verbose"]];

/// The text of `wsl.exe` output: UTF-16LE when it has a byte order mark or a NUL byte in an odd
/// position, else UTF-8; carriage returns dropped.
#[must_use]
pub fn decode(bytes: &[u8]) -> String {
    let body = bytes.strip_prefix(&[0xff, 0xfe]);
    let utf16 = body.is_some() || bytes.as_chunks::<2>().0.iter().any(|&[low, high]| low != 0 && high == 0);
    let text = if utf16 {
        let units: Vec<u16> =
            body.unwrap_or(bytes).as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.replace('\r', "").trim_start_matches('\u{feff}').to_owned()
}

/// `WSL version 2.4.11.0 (Direct3D 1.611.1, DXCore 10.0.26100.1)` from `wsl --version`: the first line's
/// value is the WSL version; the Direct3D and `DXCore` lines keep their names in every language.
#[must_use]
pub fn version_summary(text: &str) -> Option<String> {
    let value = |line: &str| line.split_once(':').map(|(_, v)| v.trim().to_owned());
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let wsl = value(lines.next()?)?;
    let named = |name: &str| text.lines().find(|l| l.contains(name)).and_then(value);
    let parts: Vec<String> = [("Direct3D", named("Direct3D")), ("DXCore", named("DXCore"))]
        .into_iter()
        .filter_map(|(name, v)| v.map(|v| format!("{name} {v}")))
        .collect();
    Some(if parts.is_empty() {
        format!("WSL version {wsl}")
    } else {
        format!("WSL version {wsl} ({})", parts.join(", "))
    })
}

/// `Ubuntu (default, Running, WSL 2)` for each row of `wsl --list --verbose`: the header is
/// skipped, `*` marks the default, the name is the first word, the version the last, and the
/// state (which may be more than one word once translated) what is between.
#[must_use]
pub fn distributions(text: &str) -> Vec<String> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let line = line.trim();
            let (default, rest) =
                line.strip_prefix('*').map_or((false, line), |rest| (true, rest.trim_start()));
            let words: Vec<&str> = rest.split_whitespace().collect();
            let (name, version) = (words.first()?, words.last()?);
            if words.len() < 3 || !version.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let state = words[1..words.len() - 1].join(" ");
            let default = if default { "default, " } else { "" };
            Some(format!("{name} ({default}{state}, WSL {version})"))
        })
        .collect()
}

/// One call's output, or why there is none, with the first line of what it printed.
fn call(program: &str, flags: &[&str]) -> (String, Result<(), String>) {
    let mut argv = vec![program.to_owned()];
    argv.extend(flags.iter().map(|a| (*a).to_owned()));
    let result = run_child_with_env(&argv, ENV, CALL_TIMEOUT, OUTPUT_MAX);
    let text = decode(&result.output);
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("no output").trim().to_owned();
    let outcome = match result.outcome {
        ChildOutcome::Exited(0) => Ok(()),
        ChildOutcome::Exited(code) => Err(format!("exit {code}: {first}")),
        ChildOutcome::TimedOut => Err(format!("did not finish in {} s", CALL_TIMEOUT.as_secs())),
        ChildOutcome::NotFound => Err("not found".to_owned()),
        ChildOutcome::SpawnFailed(error) => Err(format!("did not start: {error}")),
    };
    (text, outcome)
}

/// The report from running `program` (`wsl.exe`, or a stand-in in tests).
#[must_use]
pub fn wsl_report_with(rel_path: &str, program: &str) -> Produced {
    let mut results = Vec::new();
    let mut details = String::new();
    for args in CALLS {
        let (text, outcome) = call(program, args);
        if outcome == Err("not found".to_owned()) {
            return Produced {
                rel_path: rel_path.to_owned(),
                status: Status::Skipped,
                reason: "wsl.exe is not installed".to_owned(),
                ..Produced::default()
            };
        }
        let command = format!("wsl {}", args.join(" "));
        let _ = writeln!(details, "[{command}]");
        details.push_str(&text);
        if !text.ends_with('\n') {
            details.push('\n');
        }
        details.push('\n');
        match (args[0], outcome) {
            ("--version", Ok(())) => {
                results.push(version_summary(&text).unwrap_or_else(|| format!("{command}: no version line")));
            }
            ("--list", Ok(())) => {
                let found = distributions(&text);
                if found.is_empty() {
                    results.push("no distribution listed".to_owned());
                } else {
                    results.push(format!("distributions: {}", found.join(", ")));
                }
            }
            // `--status` has no line of its own at the top: the default version is in the details.
            (_, Ok(())) => {}
            (_, Err(reason)) => results.push(format!("{command}: {reason}")),
        }
    }
    let mut text = "WSL as Windows sees it: wsl --version, --status and --list --verbose. No distribution \
                    is started.\n\n"
        .to_owned();
    for line in results {
        let _ = writeln!(text, "result: {line}");
    }
    text.push('\n');
    text.push_str(&details);
    Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Collected,
        data: text.into_bytes(),
        reason: String::new(),
        via: "wsl.exe".to_owned(),
    }
}

/// The `system/wsl.txt` source on Windows.
#[must_use]
pub fn wsl_report(rel_path: &str) -> Vec<Produced> {
    vec![wsl_report_with(rel_path, "wsl.exe")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "wsl_tests.rs"]
mod tests;
