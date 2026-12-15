// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/tracefs.rs`.

use std::fs;
use std::sync::Mutex;

use super::*;
use crate::bundle::source::{Gate, SourceOptions, Status};
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put, text_of};

const CAP: Bytes = Bytes::kib(8);
const LIMITS: Limits = Limits { cap: CAP, skip_top: false };

/// A tracefs directory with an idle top-level buffer.
fn tracefs() -> PrivateTempDir {
    let dir = PrivateTempDir::create("tracefs").unwrap();
    buffer(dir.path(), "", "0", "nop", "");
    dir
}

/// Writes the attribute files of the buffer at `root/<sub>`.
fn buffer(root: &Path, sub: &str, tracing_on: &str, tracer: &str, events: &str) {
    for (name, contents) in [
        ("tracing_on", format!("{tracing_on}\n")),
        ("current_tracer", format!("{tracer}\n")),
        ("buffer_size_kb", "1408\n".to_owned()),
        ("set_event", events.to_owned()),
        ("trace", format!("# tracer: {tracer}\nline of {sub}\n")),
    ] {
        put(root, format!("{sub}/{name}").trim_start_matches('/'), contents);
    }
}

fn run(root: &Path) -> Vec<Produced> {
    active_traces(&FsReader::default(), &[root], LIMITS)
}

fn paths(out: &[Produced]) -> Vec<&str> {
    out.iter().map(|produced| produced.rel_path.as_str()).collect()
}

#[test]
fn an_idle_top_level_buffer_is_listed_and_not_copied() {
    let dir = tracefs();
    let out = run(dir.path());
    assert_eq!(paths(&out), [SUMMARY_REL_PATH]);
    assert_eq!(
        text_of(&out[0].data),
        "result: 1 trace instances, 0 recording GPU events\n\
         top: tracing_on=0 current_tracer=nop buffer_size_kb=1408 events=0\n"
    );
}

#[test]
fn an_instance_with_gpu_events_is_copied() {
    let dir = tracefs();
    let events = "xe:xe_exec_queue_create\nxe:xe_sched_job_run\nsched:sched_switch\n";
    buffer(dir.path(), "instances/hang", "1", "nop", events);
    let out = run(dir.path());
    assert_eq!(paths(&out), [SUMMARY_REL_PATH, "tools/active-trace-instances-hang.txt"]);
    assert_eq!(out[1].status, Status::Collected);
    assert!(text_of(&out[1].data).contains("line of instances/hang"));
    assert_eq!(
        text_of(&out[0].data),
        "result: 2 trace instances, 1 recording GPU events\n\
         top: tracing_on=0 current_tracer=nop buffer_size_kb=1408 events=0\n\
         instances/hang: tracing_on=1 current_tracer=nop buffer_size_kb=1408 events=3 gpu_events=xe:2 \
         copy=tools/active-trace-instances-hang.txt\n"
    );
}

#[test]
fn every_gpu_event_system_counts() {
    let dir = tracefs();
    let events = "i915:i915_request_add\ndrm:drm_vblank_event\ngpu_scheduler:drm_run_job\ndma_fence:dma_fence_signaled\n";
    buffer(dir.path(), "instances/all", "1", "nop", events);
    let out = run(dir.path());
    assert!(text_of(&out[0].data).contains("gpu_events=i915:1,gpu_scheduler:1,dma_fence:1,drm:1"));
}

#[test]
fn an_event_of_another_system_is_not_a_gpu_event() {
    let dir = tracefs();
    // A system whose name only starts like a GPU one.
    buffer(dir.path(), "instances/other", "1", "nop", "sched:sched_switch\nxen:xen_mc_batch\ni915x:event\n");
    let out = run(dir.path());
    assert_eq!(paths(&out), [SUMMARY_REL_PATH]);
    assert!(text_of(&out[0].data).starts_with("result: 2 trace instances, 0 recording GPU events\n"));
}

#[test]
fn a_tracer_other_than_nop_is_copied() {
    let dir = tracefs();
    buffer(dir.path(), "", "1", "function", "");
    let out = run(dir.path());
    assert_eq!(paths(&out), [SUMMARY_REL_PATH, "tools/active-trace-top.txt"]);
    assert!(text_of(&out[0].data).contains("top: tracing_on=1 current_tracer=function"));
}

#[test]
fn an_instance_named_top_does_not_take_the_top_level_entry() {
    let dir = tracefs();
    buffer(dir.path(), "", "1", "function", "");
    buffer(dir.path(), "instances/top", "1", "function", "");
    let out = run(dir.path());
    assert_eq!(
        paths(&out),
        [SUMMARY_REL_PATH, "tools/active-trace-top.txt", "tools/active-trace-instances-top.txt"]
    );
}

#[test]
fn instance_names_become_valid_and_distinct_entry_names() {
    let dir = tracefs();
    for name in ["a b", "a_b", "a?b"] {
        buffer(dir.path(), &format!("instances/{name}"), "1", "function", "");
    }
    let out = run(dir.path());
    let mut names = paths(&out)[1..].to_vec();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "tools/active-trace-instances-a_b-1.txt",
            "tools/active-trace-instances-a_b-2.txt",
            "tools/active-trace-instances-a_b.txt",
        ]
    );
}

#[test]
fn the_debugfs_fallback_is_used_when_tracefs_is_not_there() {
    let missing = PrivateTempDir::create("tracefs").unwrap();
    let fallback = tracefs();
    buffer(fallback.path(), "", "1", "function", "");
    let none = missing.path().join("none");
    let out = active_traces(&FsReader::default(), &[&none, fallback.path()], LIMITS);
    assert_eq!(paths(&out), [SUMMARY_REL_PATH, "tools/active-trace-top.txt"]);
    assert_eq!(out[0].via, fallback.path().to_string_lossy());
}

#[test]
fn the_tracefs_roots_are_the_parents_of_the_event_directories() {
    let roots: Vec<&Path> = tracefs_roots().collect();
    assert_eq!(roots, [Path::new("/sys/kernel/tracing"), Path::new("/sys/kernel/debug/tracing")]);
}

#[test]
fn no_tracefs_is_skipped() {
    let dir = PrivateTempDir::create("tracefs").unwrap();
    let out = run(&dir.path().join("none"));
    assert_eq!(paths(&out), [SUMMARY_REL_PATH]);
    assert_eq!((out[0].status, out[0].reason.as_str()), (Status::Skipped, "tracefs is not mounted"));
}

#[test]
fn a_tracefs_that_cannot_be_entered_needs_root() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tracefs();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
    let out = run(dir.path());
    let entered = fs::metadata(dir.path().join("tracing_on")).is_ok();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    if entered {
        return; // running as root: nothing is denied
    }
    assert_eq!(paths(&out), [SUMMARY_REL_PATH]);
    assert_eq!((out[0].status, out[0].reason.as_str()), (Status::Skipped, "needs root"));
}

#[test]
fn a_denied_root_does_not_hide_a_later_one() {
    use std::os::unix::fs::PermissionsExt;
    let denied = tracefs();
    let fallback = tracefs();
    fs::set_permissions(denied.path(), fs::Permissions::from_mode(0o000)).unwrap();
    let out = active_traces(&FsReader::default(), &[denied.path(), fallback.path()], LIMITS);
    fs::set_permissions(denied.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(out[0].status, Status::Collected);
    assert_eq!(out[0].via, fallback.path().to_string_lossy());
}

struct Denied;

impl Reader for Denied {
    fn read(&self, _path: &Path, _max: Bytes, _keep: Keep) -> ReadResult {
        ReadResult { outcome: ReadOutcome::Denied, ..ReadResult::default() }
    }
}

#[test]
fn a_tracefs_that_cannot_be_read_needs_root() {
    let dir = tracefs();
    let out = active_traces(&Denied, &[dir.path()], LIMITS);
    assert_eq!(paths(&out), [SUMMARY_REL_PATH]);
    assert_eq!((out[0].status, out[0].reason.as_str()), (Status::Skipped, "needs root"));
}

/// Records the paths asked for.
#[derive(Default)]
struct Spy {
    asked: Mutex<Vec<String>>,
}

impl Reader for Spy {
    fn read(&self, path: &Path, max: Bytes, keep: Keep) -> ReadResult {
        self.asked.lock().unwrap().push(path.to_string_lossy().into_owned());
        FsReader::default().read(path, max, keep)
    }
}

#[test]
fn trace_pipe_is_never_opened_and_trace_is_not_read_through_the_reader() {
    let dir = tracefs();
    buffer(dir.path(), "instances/hang", "1", "function", "");
    put(dir.path(), "instances/hang/trace_pipe", "must not be read");
    let spy = Spy::default();
    let out = active_traces(&spy, &[dir.path()], LIMITS);
    assert_eq!(out.len(), 2);
    let asked = spy.asked.lock().unwrap();
    assert!(asked.iter().all(|path| !path.ends_with("trace_pipe") && !path.ends_with("/trace")));
}

#[test]
fn a_copy_cut_by_the_cap_keeps_the_newest_whole_lines() {
    let dir = tracefs();
    buffer(dir.path(), "", "1", "function", "");
    let lines = (0..2000).fold(String::new(), |mut all, n| {
        let _ = writeln!(all, "event {n:05}");
        all
    });
    put(dir.path(), "trace", &lines);
    let out = run(dir.path());
    assert_eq!(out[1].status, Status::Truncated);
    let copy = text_of(&out[1].data);
    assert!(copy.starts_with("event "), "{}", &copy[..20]);
    assert!(copy.ends_with("event 01999\n"));
    assert!(copy.len() <= 8192);
    assert!(copy.lines().all(|line| line.len() == 11));
}

#[test]
fn a_copy_that_cannot_be_read_is_reported_with_its_reason() {
    let dir = tracefs();
    buffer(dir.path(), "", "1", "function", "");
    // A directory cannot be read as a file.
    std::fs::remove_file(dir.path().join("trace")).unwrap();
    std::fs::create_dir(dir.path().join("trace")).unwrap();
    let out = run(dir.path());
    assert_eq!(out[1].status, Status::Failed);
    let summary = text_of(&out[0].data);
    assert!(summary.contains(" not copied: "), "{summary}");
    assert!(!summary.contains("copy="), "{summary}");
}

#[test]
fn an_empty_mount_point_is_passed_over_for_the_next_root() {
    let empty = PrivateTempDir::create("tracefs").unwrap();
    let fallback = tracefs();
    let out = active_traces(&FsReader::default(), &[empty.path(), fallback.path()], LIMITS);
    assert_eq!(out[0].via, fallback.path().to_string_lossy());
}

#[test]
fn a_name_with_a_newline_cannot_forge_a_summary_line() {
    let dir = tracefs();
    let name = "x\nresult: 0 trace instances, 0 recording GPU events";
    buffer(dir.path(), &format!("instances/{name}"), "1", "nop", "");
    let out = run(dir.path());
    let summary = text_of(&out[0].data);
    assert_eq!(summary.lines().count(), 3, "{summary}");
    assert_eq!(summary.matches("result:").count(), 2);
    assert!(summary.lines().all(|line| line.starts_with("result: 2") || !line.starts_with("result:")));
}

#[test]
fn only_so_many_instances_are_examined() {
    let dir = tracefs();
    for n in 0..(MAX_INSTANCES + 3) {
        buffer(dir.path(), &format!("instances/i{n:03}"), "0", "nop", "");
    }
    let summary = text_of(&run(dir.path())[0].data);
    assert!(summary.starts_with(&format!("result: {} trace instances", MAX_INSTANCES + 1)));
    assert!(summary.ends_with("not examined: 3 more instances\n"), "{summary}");
}

#[test]
fn the_top_level_buffer_is_left_alone_with_trace() {
    let dir = tracefs();
    buffer(dir.path(), "", "1", "function", "");
    buffer(dir.path(), "instances/mine", "1", "function", "");
    let limits = Limits { skip_top: true, ..LIMITS };
    let out = active_traces(&FsReader::default(), &[dir.path()], limits);
    assert_eq!(paths(&out), [SUMMARY_REL_PATH, "tools/active-trace-instances-mine.txt"]);
    let summary = text_of(&out[0].data);
    assert!(summary.starts_with("result: 2 trace instances, 1 recording GPU events\n"));
    assert!(summary.contains("top: skipped: used by --trace\n"));
}

#[test]
fn the_row_needs_root_and_keeps_the_tail_within_the_profile_cap() {
    for (profile, cap) in [(Profile::Default, Bytes::mib(1)), (Profile::Full, Bytes::mib(64))] {
        let options = SourceOptions { profile, ..SourceOptions::default() };
        let table = crate::sources::linux::table(&options, &crate::sources::Tools::default());
        let row = table.iter().find(|row| row.rel_path == SUMMARY_REL_PATH).unwrap();
        assert_eq!(row.gate, Gate::Root);
        assert_eq!(row.group, GROUP);
        assert_eq!(row.max_bytes, cap);
        assert_eq!(row.keep, Keep::Tail);
        assert_eq!(row.timeout, SOURCE_TIMEOUT);
    }
}

#[test]
fn the_cap_follows_the_profile() {
    assert_eq!(trace_cap(Profile::Minimal), Bytes::mib(1));
    assert_eq!(trace_cap(Profile::Default), Bytes::mib(1));
    assert_eq!(trace_cap(Profile::Full), Bytes::mib(64));
}
