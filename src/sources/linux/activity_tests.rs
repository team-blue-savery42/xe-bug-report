// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/activity.rs`. The sysfs and `/proc` trees are built in
//! temporary directories with the attribute names of i915 and xe.

use std::fs;

use super::*;
use crate::pci::PciAddress;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put, text_of};

fn sample(actual: u64, idle_ms: u64, throttle: u64, reasons: &[&str]) -> GtSample {
    GtSample {
        actual_mhz: Some(actual),
        requested_mhz: Some(actual + 50),
        idle_ms: Some(idle_ms),
        idle_status: None,
        throttle: Some(throttle),
        reasons: reasons.iter().map(|r| (*r).to_owned()).collect(),
    }
}

fn client(pid: u32, fd: u32, lines: &[&str]) -> Client {
    Client { pid, comm: "app".to_owned(), fd, lines: lines.iter().map(|l| (*l).to_owned()).collect() }
}

#[test]
fn the_gts_of_xe_and_i915_are_found_with_their_reasons() {
    let dir = PrivateTempDir::create("sysfs").unwrap();
    let root = dir.path();
    put(root, "xe/tile0/gt0/freq0/act_freq", "1200\n");
    put(root, "xe/tile0/gt0/freq0/throttle/status", "0\n");
    put(root, "xe/tile0/gt0/freq0/throttle/reason_pl1", "0\n");
    put(root, "xe/tile0/gt1/gtidle/idle_residency_ms", "5\n");
    put(root, "i915/drm/card1/gt/gt0/rps_act_freq_mhz", "300\n");
    put(root, "i915/drm/card1/gt/gt0/throttle_reason_status", "0\n");
    put(root, "i915/drm/card1/gt/gt0/throttle_reason_thermal", "0\n");

    let xe = gt_files(&root.join("xe"));
    // tile0/gt1 has no freq0 directory (a media GT on some kernels): it has no frequency to read.
    assert_eq!(xe.len(), 1, "{xe:?}");
    assert_eq!(xe[0].label, "tile0/gt0");
    assert_eq!(xe[0].reasons, [("pl1".to_owned(), root.join("xe/tile0/gt0/freq0/throttle/reason_pl1"))]);
    let i915 = gt_files(&root.join("i915"));
    assert_eq!(i915.len(), 1);
    assert_eq!(i915[0].label, "gt0");
    assert_eq!(i915[0].idle_ms, root.join("i915/drm/card1/gt/gt0/rc6_residency_ms"));
    assert_eq!(i915[0].reasons.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["thermal"]);
}

#[test]
fn a_gt_is_idle_busy_or_busy_and_throttled() {
    let two = Duration::from_secs(2);
    assert_eq!(
        describe_gt(&sample(300, 1000, 0, &[]), &sample(300, 2990, 0, &[]), two),
        "idle: idle 99%, 300 MHz (requested 350 MHz)"
    );
    assert_eq!(
        describe_gt(&sample(1500, 1000, 0, &[]), &sample(1550, 1200, 0, &[]), two),
        "busy: idle 10%, 1550 MHz (requested 1600 MHz)"
    );
    assert_eq!(
        describe_gt(&sample(1500, 1000, 0, &[]), &sample(900, 1000, 0x2, &["thermal", "pl1"]), two),
        "busy and throttled (pl1, thermal): idle 0%, 900 MHz (requested 950 MHz)"
    );
    assert_eq!(
        describe_gt(&sample(1500, 1000, 0, &[]), &sample(900, 1000, 0x8, &[]), two),
        "busy and throttled: idle 0%, 900 MHz (requested 950 MHz)"
    );
    assert_eq!(
        describe_gt(&sample(300, 0, 0, &[]), &sample(300, 2000, 1, &["pl4"]), two),
        "idle: idle 100%, 300 MHz (requested 350 MHz), throttle reasons set: pl4"
    );
    let unknown = GtSample { actual_mhz: Some(300), ..GtSample::default() };
    assert_eq!(describe_gt(&unknown, &unknown, two), "idle residency unknown, 300 MHz (requested ? MHz)");
}

#[test]
fn a_gt_held_awake_names_its_idle_state_and_forcewake_references() {
    let info = "graphics version 20.02\ngt0 force wake 18\ngt1 force wake 0\ngt2 force wake x\n";
    assert_eq!(forcewake_counts(info), [("gt0".to_owned(), 18), ("gt1".to_owned(), 0)]);
    assert_eq!(
        held_awake("0000:03:00.0 tile0/gt0", Some("gt-c0"), Some(18), true),
        "0000:03:00.0 tile0/gt0: held awake: not idle, yet no client used an engine \
         (idle status gt-c0, 18 forcewake references held)"
    );
    assert_eq!(
        held_awake("gt0", None, Some(0), false),
        "gt0: held awake: not idle, yet no client this user can see used an engine"
    );
}

#[test]
fn engine_use_comes_from_time_or_from_cycles() {
    let second = Duration::from_secs(1);
    // i915: nanoseconds, two video engines in the class.
    let before = client(1, 3, &["drm-engine-render: 100000000 ns", "drm-engine-video: 0 ns"]);
    let after = client(
        1,
        3,
        &[
            "drm-engine-render: 350000000 ns",
            "drm-engine-video: 1000000000 ns",
            "drm-engine-capacity-video: 2",
        ],
    );
    assert_eq!(engine_use(&before, &after, second), [("video".to_owned(), 500), ("render".to_owned(), 250)]);
    // xe: cycles against the total.
    let before = client(2, 4, &["drm-cycles-rcs: 1000", "drm-total-cycles-rcs: 10000", "drm-cycles-ccs: 5"]);
    let after = client(
        2,
        4,
        &[
            "drm-cycles-rcs: 1300",
            "drm-total-cycles-rcs: 11000",
            "drm-cycles-ccs: 5",
            "drm-total-cycles-ccs: 9",
        ],
    );
    assert_eq!(engine_use(&before, &after, second), [("rcs".to_owned(), 300)]);
    assert_eq!(percent(305), "30.5%");
}

#[test]
fn the_busiest_client_is_matched_by_its_client_id() {
    let elapsed = Duration::from_secs(1);
    let first = [
        client(5, 7, &["drm-client-id: 12", "drm-pdev: 0000:00:02.0", "drm-engine-render: 0 ns"]),
        client(6, 3, &["drm-client-id: 13", "drm-pdev: 0000:00:02.0", "drm-engine-render: 0 ns"]),
    ];
    let second = [
        client(6, 3, &["drm-client-id: 13", "drm-pdev: 0000:00:02.0", "drm-engine-render: 900000000 ns"]),
        client(5, 7, &["drm-client-id: 12", "drm-pdev: 0000:00:02.0", "drm-engine-render: 100000000 ns"]),
    ];
    let busy = busy_clients(&first, &second, elapsed);
    assert_eq!(
        busy.iter().map(|(line, _)| line.as_str()).collect::<Vec<_>>(),
        ["pid 6 (app) on 0000:00:02.0: render 90.0%", "pid 5 (app) on 0000:00:02.0: render 10.0%"]
    );
}

#[test]
fn a_suspended_device_is_not_read_and_an_awake_one_is_sampled_twice() {
    let dir = PrivateTempDir::create("activity").unwrap();
    let root = dir.path();
    put(root, "sys/a/power/runtime_status", "suspended\n");
    put(root, "sys/a/drm/card0/gt/gt0/rps_act_freq_mhz", "300\n");
    put(root, "sys/b/power/runtime_status", "active\n");
    put(root, "sys/b/tile0/gt0/freq0/act_freq", "1200\n");
    put(root, "sys/b/tile0/gt0/freq0/cur_freq", "1200\n");
    put(root, "sys/b/tile0/gt0/gtidle/idle_residency_ms", "1000\n");
    put(root, "sys/b/tile0/gt0/gtidle/idle_status", "gt-c0\n");
    put(root, "dri/0000:03:00.0/info", "gt0 force wake 2\n");
    put(root, "sys/b/tile0/gt0/freq0/throttle/status", "0\n");
    put(root, "proc/9/comm", "app\n");
    fs::create_dir_all(root.join("proc/9/fd")).unwrap();
    std::os::unix::fs::symlink("/dev/dri/renderD129", root.join("proc/9/fd/4")).unwrap();
    put(root, "proc/9/fdinfo/4", "drm-client-id:\t3\ndrm-pdev:\t0000:03:00.0\ndrm-cycles-rcs:\t5\n");
    let devices = [
        GpuDevice {
            bdf: PciAddress { domain: 0, bus: 0, device: 2, function: 0 },
            os_path: root.join("sys/a").to_string_lossy().into_owned(),
        },
        GpuDevice {
            bdf: PciAddress { domain: 0, bus: 3, device: 0, function: 0 },
            os_path: root.join("sys/b").to_string_lossy().into_owned(),
        },
    ];
    let reader = FsReader::default();
    let produced =
        gpu_activity(&reader, &devices, &root.join("dri"), &root.join("proc"), "system/gpu-activity.txt");
    let text = text_of(&produced[0].data);
    assert!(text.contains("result: 0000:00:02.0: runtime-suspended, so idle; not read\n"), "{text}");
    // The idle residency did not move: the GT was busy the whole time.
    assert!(
        text.contains("result: 0000:03:00.0 tile0/gt0: busy: idle 0%, 1200 MHz (requested 1200 MHz)\n"),
        "{text}"
    );
    assert!(text.contains("result: no DRM client used an engine\n"), "{text}");
    assert!(
        text.contains(
            "result: 0000:03:00.0 tile0/gt0: held awake: not idle, yet no client used an engine \
             (idle status gt-c0, 2 forcewake references held)\n"
        ),
        "{text}"
    );
    assert!(text.contains("idle status: gt-c0 -> gt-c0\nforcewake references (debugfs info): 2\n"), "{text}");
    let asked = reader.asked.lock().unwrap();
    assert!(!asked.iter().any(|p| p.contains("sys/a/drm")), "{asked:?}");
    assert_eq!(asked.iter().filter(|p| p.ends_with("act_freq")).count(), 2, "{asked:?}");
}
