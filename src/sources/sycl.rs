// SPDX-License-Identifier: MIT
//! `tools/sycl-ls-trace.txt`: `sycl-ls` with the SYCL runtime's discovery tracing on, so a device
//! that `tools/sycl-ls.txt` lacks comes with the reason.
//!
//! `SYCL_UR_TRACE=1` makes the DPC++ runtime trace how Unified Runtime discovers its adapters and
//! devices: it sets `UR_LOG_LOADER` and the adapter loggers to `level:info;output:stdout`, so the
//! loader's and the adapters' own messages land in the output next to the listing.

use std::time::Duration;

use crate::bundle::source::{Produced, Status};
use crate::procio::{ChildOutcome, find_in_path, run_child_with_env};
use crate::units::Bytes;

/// The environment `sycl-ls` runs with: adapter and device discovery traced.
pub const TRACE_ENV: &[(&str, &str)] = &[("SYCL_UR_TRACE", "1")];
/// Wall-clock limit of the traced `sycl-ls`, that of the other user-mode tools.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// Largest output kept: the trace is a few KiB per adapter.
const OUTPUT_MAX: Bytes = Bytes::kib(256);

/// The text of `tools/sycl-ls-trace.txt` from what `sycl-ls` printed and how it ended.
#[must_use]
pub fn format_report(output: &str, outcome: &ChildOutcome, truncated: bool) -> String {
    let end = match outcome {
        ChildOutcome::Exited(0) | ChildOutcome::NotFound | ChildOutcome::SpawnFailed(_) => String::new(),
        ChildOutcome::Exited(code) => format!("\n(sycl-ls exited with code {code})\n"),
        ChildOutcome::TimedOut => format!("\n(sycl-ls was killed after {} s)\n", TIMEOUT.as_secs()),
    };
    let cut = if truncated { format!("(output cut at {})\n", OUTPUT_MAX.human()) } else { String::new() };
    format!(
        "sycl-ls with SYCL_UR_TRACE=1: Unified Runtime's adapter and device discovery, logged by the loader \
         and the adapters, around the listing.\n\n{}{}{end}{cut}",
        output.trim_end(),
        if output.trim().is_empty() { "(no output)\n" } else { "\n" }
    )
}

/// The `tools/sycl-ls-trace.txt` source: `sycl-ls` from PATH with [`TRACE_ENV`].
#[must_use]
pub fn sycl_ls_trace(rel_path: &str) -> Vec<Produced> {
    let Some(sycl_ls) = find_in_path("sycl-ls") else {
        return vec![Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Skipped,
            reason: "sycl-ls is not installed".to_owned(),
            ..Produced::default()
        }];
    };
    let argv = [sycl_ls.to_string_lossy().into_owned()];
    let result = run_child_with_env(&argv, TRACE_ENV, TIMEOUT, OUTPUT_MAX);
    if let ChildOutcome::SpawnFailed(error) = &result.outcome {
        return vec![Produced {
            rel_path: rel_path.to_owned(),
            status: Status::Failed,
            reason: format!("sycl-ls did not start: {error}"),
            ..Produced::default()
        }];
    }
    let output = String::from_utf8_lossy(&result.output);
    vec![Produced {
        rel_path: rel_path.to_owned(),
        status: Status::Collected,
        data: format_report(&output, &result.outcome, result.truncated).into_bytes(),
        reason: String::new(),
        via: "SYCL_UR_TRACE=1 sycl-ls".to_owned(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trace_keeps_the_output_and_says_how_sycl_ls_ended() {
        let output = "<LOADER>[INFO]: loaded adapter 0x1 (libur_adapter_level_zero.so.0)\n\
                      [level_zero:gpu][level_zero:0] Intel(R) oneAPI Unified Runtime over Level-Zero, B70\n";
        let text = format_report(output, &ChildOutcome::Exited(0), false);
        assert!(text.starts_with("sycl-ls with SYCL_UR_TRACE=1:"), "{text}");
        assert!(text.ends_with("Level-Zero, B70\n"), "{text}");
        let text = format_report("", &ChildOutcome::Exited(1), true);
        assert!(
            text.ends_with("(no output)\n\n(sycl-ls exited with code 1)\n(output cut at 256.0 KiB)\n"),
            "{text}"
        );
        let text = format_report("x\n", &ChildOutcome::TimedOut, false);
        assert!(text.ends_with("x\n\n(sycl-ls was killed after 20 s)\n"), "{text}");
    }
}
