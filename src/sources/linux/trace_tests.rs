// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/trace.rs`.

use super::*;
use crate::bundle::source::Profile;
use crate::procio::PrivateTempDir;

#[test]
fn the_buffer_is_split_between_the_cpus_within_bounds() {
    assert_eq!(buffer_kib(0), 16 * 1024);
    assert_eq!(buffer_kib(8), 16 * 1024);
    assert_eq!(buffer_kib(32), 8 * 1024);
    assert_eq!(buffer_kib(512), 1024);
}

#[test]
fn only_the_event_systems_the_kernel_has_are_enabled() {
    let dir = PrivateTempDir::create("tracefs").unwrap();
    assert!(present_systems(dir.path()).is_empty());
    for system in ["drm", "xe", "dma_fence", "kvm"] {
        std::fs::create_dir(dir.path().join(system)).unwrap();
    }
    assert_eq!(present_systems(dir.path()), ["xe", "dma_fence", "drm"]);
}

#[test]
fn the_trace_cmd_command_lines() {
    assert_eq!(
        start_argv(&["xe", "drm"], 8192),
        ["trace-cmd", "start", "-b", "8192", "-e", "xe", "-e", "drm", "-e", "sched:sched_switch"]
    );
    assert_eq!(stop_argv(), ["trace-cmd", "stop"]);
    assert_eq!(
        extract_argv(Path::new("/tmp/t/gpu-trace.dat")),
        ["trace-cmd", "extract", "-o", "/tmp/t/gpu-trace.dat"]
    );
    assert_eq!(reset_argv(None), ["trace-cmd", "reset"]);
    assert_eq!(reset_argv(Some(1408)), ["trace-cmd", "reset", "-b", "1408"]);
}

#[test]
fn the_ring_buffer_size_is_read_as_tracefs_writes_it() {
    assert_eq!(parse_buffer_size_kib("1408\n"), Some(1408));
    assert_eq!(parse_buffer_size_kib("7 (expanded: 1408)\n"), Some(1408));
    assert_eq!(parse_buffer_size_kib("X\n"), None);
    assert_eq!(parse_buffer_size_kib(""), None);
}

#[test]
fn both_rows_need_root() {
    let rows = sources(&TraceRecording::default(), || true);
    let paths: Vec<&str> = rows.iter().map(|row| row.rel_path.as_str()).collect();
    assert_eq!(paths, [trace::LOG_REL_PATH, DAT_REL_PATH]);
    assert!(rows.iter().all(|row| row.gate == Gate::Root && row.profile == Profile::Minimal));
}
