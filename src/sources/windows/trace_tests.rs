// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/windows/trace.rs`.

use super::*;
use crate::procio::PrivateTempDir;

fn exited(code: i32, output: &str) -> ChildResult {
    ChildResult {
        outcome: ChildOutcome::Exited(code),
        output: output.as_bytes().to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

#[test]
fn the_wpr_command_lines() {
    assert_eq!(start_argv(), ["wpr", "-start", "GPU", "-start", "Video.light", "-filemode"]);
    assert_eq!(stop_argv(Path::new("t/gpu-trace.etl")), ["wpr", "-stop", "t/gpu-trace.etl"]);
    assert_eq!(cancel_argv(), ["wpr", "-cancel"]);
}

#[test]
fn a_call_is_logged_with_how_it_ended() {
    let ok = exited(0, "\nThe trace was successfully saved.\n");
    assert_eq!(format_call(&cancel_argv(), &ok), "wpr -cancel:\n  The trace was successfully saved.\n");
    let busy = exited(-984_076_288, "There are profiles already running.\n");
    assert_eq!(
        format_call(&start_argv(), &busy),
        "wpr -start GPU -start Video.light -filemode: (exit code -984076288)\n  There are profiles already running.\n"
    );
    let missing = ChildResult { outcome: ChildOutcome::NotFound, ..exited(0, "") };
    assert_eq!(format_call(&cancel_argv(), &missing), "wpr -cancel: (wpr not found)\n");
    assert_eq!(format_duration(Duration::from_millis(30_400), false), "recorded for 30 s\n");
    assert_eq!(
        format_duration(Duration::from_secs(7), true),
        "recorded for 7 s, stopped early with Ctrl+C\n"
    );
}

#[test]
fn the_trace_entry_is_the_whole_file_or_why_not() {
    let dir = PrivateTempDir::create("trace").unwrap();
    let etl = dir.path().join(ETL_NAME);
    std::fs::write(&etl, [0u8, 1, 2, 0xff]).unwrap();
    let entry = etl_entry(Some(&etl));
    assert_eq!((entry.rel_path.as_str(), entry.status), (ETL_REL_PATH, Status::Collected));
    assert_eq!(entry.data, [0u8, 1, 2, 0xff]);
    let none = etl_entry(None);
    assert_eq!(
        (none.status, none.reason.as_str()),
        (Status::Skipped, "no trace file; see tools/gpu-trace.txt")
    );
    let gone = etl_entry(Some(&dir.path().join("absent.etl")));
    assert_eq!((gone.status, gone.reason.as_str()), (Status::Failed, "the trace file is gone"));
}

#[test]
fn a_small_trace_stays_and_the_oversize_path_replaces_the_extension() {
    let dir = PrivateTempDir::create("trace").unwrap();
    let etl = dir.path().join(ETL_NAME);
    std::fs::write(&etl, b"small").unwrap();
    let mut recording = TraceRecording { log: "log\n".to_owned(), etl: Some(etl.clone()) };
    keep_oversize(&mut recording, &dir.path().join("bundle.zip"));
    assert_eq!(recording, TraceRecording { log: "log\n".to_owned(), etl: Some(etl) });
    assert_eq!(oversize_path(Path::new("out/bundle.zip")), Path::new("out/bundle.etl"));
}

#[test]
fn both_rows_need_elevation_and_carry_the_recording() {
    struct NoReads;
    impl crate::bundle::source::Reader for NoReads {
        fn read(&self, _: &Path, _: Bytes, _: Keep) -> crate::bundle::source::ReadResult {
            panic!("the log row reads no file")
        }
    }
    let recording = TraceRecording { log: "recorded for 30 s\n".to_owned(), etl: None };
    let rows = sources(&recording, || true);
    let paths: Vec<&str> = rows.iter().map(|row| row.rel_path.as_str()).collect();
    assert_eq!(paths, [LOG_REL_PATH, ETL_REL_PATH]);
    for row in &rows {
        assert_eq!(row.gate, Gate::Elevated, "{}", row.rel_path);
        assert_eq!(row.group, "trace", "{}", row.rel_path);
        assert_eq!(row.profile, Profile::Minimal, "{}", row.rel_path);
    }
    assert_eq!(rows[1].max_bytes, ETL_MAX);
    let crate::bundle::source::Spec::Builtin(produce) = &rows[0].spec else { panic!("not a builtin") };
    let produced = produce(&NoReads);
    assert_eq!(produced[0].data, b"recorded for 30 s\n");
}
