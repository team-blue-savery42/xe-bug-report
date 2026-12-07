// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/trace.rs`.

use super::*;
use crate::bundle::source::{ReadResult, Reader, Spec};
use crate::procio::PrivateTempDir;

fn exited(code: i32, output: &str) -> ChildResult {
    ChildResult {
        outcome: ChildOutcome::Exited(code),
        output: output.as_bytes().to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().copied().map(str::to_owned).collect()
}

#[test]
fn a_call_is_logged_with_how_it_ended() {
    let ok = exited(0, "\nThe trace was successfully saved.\n");
    assert_eq!(
        format_call(&argv(&["wpr", "-cancel"]), &ok, "wpr"),
        "wpr -cancel:\n  The trace was successfully saved.\n"
    );
    let busy = exited(1, "trace-cmd: Device or resource busy\n");
    assert_eq!(
        format_call(&argv(&["trace-cmd", "start"]), &busy, "trace-cmd"),
        "trace-cmd start: (exit code 1)\n  trace-cmd: Device or resource busy\n"
    );
    let missing = ChildResult { outcome: ChildOutcome::NotFound, ..exited(0, "") };
    assert_eq!(
        format_call(&argv(&["trace-cmd", "reset"]), &missing, "trace-cmd"),
        "trace-cmd reset: (trace-cmd not found)\n"
    );
    assert_eq!(format_duration(Duration::from_millis(30_400), None), "recorded for 30 s\n");
    assert_eq!(
        format_duration(Duration::from_secs(7), Some("Ctrl+C")),
        "recorded for 7 s, stopped early with Ctrl+C\n"
    );
}

#[test]
fn the_trace_entry_is_the_whole_file_or_why_not() {
    let dir = PrivateTempDir::create("trace").unwrap();
    let file = dir.path().join("gpu-trace.dat");
    std::fs::write(&file, [0u8, 1, 2, 0xff]).unwrap();
    let entry = file_entry("tools/gpu-trace.dat", Some(&file));
    assert_eq!((entry.rel_path.as_str(), entry.status), ("tools/gpu-trace.dat", Status::Collected));
    assert_eq!(entry.data, [0u8, 1, 2, 0xff]);
    let none = file_entry("tools/gpu-trace.dat", None);
    assert_eq!(
        (none.status, none.reason.as_str()),
        (Status::Skipped, "no trace file; see tools/gpu-trace.txt")
    );
    let gone = file_entry("tools/gpu-trace.dat", Some(&dir.path().join("absent.dat")));
    assert_eq!((gone.status, gone.reason.as_str()), (Status::Failed, "the trace file is gone"));
}

#[test]
fn a_small_trace_stays_and_the_oversize_path_replaces_the_extension() {
    let dir = PrivateTempDir::create("trace").unwrap();
    let file = dir.path().join("gpu-trace.dat");
    std::fs::write(&file, b"small").unwrap();
    let mut recording = TraceRecording { log: "log\n".to_owned(), file: Some(file.clone()) };
    keep_oversize(&mut recording, &dir.path().join("bundle.zip"), "dat");
    assert_eq!(recording, TraceRecording { log: "log\n".to_owned(), file: Some(file) });
    assert_eq!(oversize_path(Path::new("out/bundle.zip"), "etl"), Path::new("out/bundle.etl"));
}

#[test]
fn both_rows_carry_the_gate_and_the_recording() {
    struct NoReads;
    impl Reader for NoReads {
        fn read(&self, _: &Path, _: Bytes, _: Keep) -> ReadResult {
            panic!("the log row reads no file")
        }
    }
    let recording = TraceRecording { log: "recorded for 30 s\n".to_owned(), file: None };
    let rows = sources(&recording, ("log", "tools/gpu-trace.dat", "trace"), Gate::Root, || true);
    let paths: Vec<&str> = rows.iter().map(|row| row.rel_path.as_str()).collect();
    assert_eq!(paths, [LOG_REL_PATH, "tools/gpu-trace.dat"]);
    for row in &rows {
        assert_eq!(row.gate, Gate::Root, "{}", row.rel_path);
        assert_eq!(row.group, "trace", "{}", row.rel_path);
        assert_eq!(row.profile, Profile::Minimal, "{}", row.rel_path);
    }
    assert_eq!(rows[1].max_bytes, FILE_MAX);
    let Spec::Builtin(produce) = &rows[0].spec else { panic!("not a builtin") };
    assert_eq!(produce(&NoReads)[0].data, b"recorded for 30 s\n");
    let Spec::Builtin(produce) = &rows[1].spec else { panic!("not a builtin") };
    assert_eq!(produce(&NoReads)[0].status, Status::Skipped);
}
