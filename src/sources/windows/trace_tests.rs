// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/windows/trace.rs`.

use super::*;
use crate::bundle::source::Profile;

#[test]
fn the_wpr_command_lines() {
    assert_eq!(start_argv(), ["wpr", "-start", "GPU", "-start", "Video.light", "-filemode"]);
    assert_eq!(stop_argv(Path::new("t/gpu-trace.etl")), ["wpr", "-stop", "t/gpu-trace.etl"]);
    assert_eq!(cancel_argv(), ["wpr", "-cancel"]);
}

#[test]
fn both_rows_need_elevation() {
    let rows = sources(&TraceRecording::default(), || true);
    let paths: Vec<&str> = rows.iter().map(|row| row.rel_path.as_str()).collect();
    assert_eq!(paths, [trace::LOG_REL_PATH, ETL_REL_PATH]);
    assert!(rows.iter().all(|row| row.gate == Gate::Elevated && row.profile == Profile::Minimal));
}
