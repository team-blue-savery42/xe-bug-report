// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/history.rs`.

use super::*;
use serde_json::json;

/// 2026-12-10T12:00:00Z in microseconds.
const T0: u64 = 1_796_904_000 * 1_000_000;
const BOOT_A: &str = "0123456789abcdef0123456789abcdef";
const BOOT_B: &str = "fedcba9876543210fedcba9876543210";
const GPU: &str = "0000:03:00.0";
const BRIDGE: &str = "0000:02:01.0";
const ROOT_PORT: &str = "0000:00:01.0";

fn gpu(bdf: &str, os_path: &str) -> GpuDevice {
    GpuDevice { bdf: PciAddress::parse(bdf).unwrap(), os_path: os_path.to_owned() }
}

fn device() -> GpuDevice {
    gpu(GPU, "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:02:01.0/0000:03:00.0")
}

fn addr(text: &str) -> PciAddress {
    PciAddress::parse(text).unwrap()
}

/// One `journalctl -o json` line of a kernel message printed for `device`.
fn entry(seconds: u64, boot: &str, device: Option<&str>, message: &str) -> String {
    let mut record = json!({
        "__REALTIME_TIMESTAMP": (T0 + seconds * 1_000_000).to_string(),
        "_BOOT_ID": boot,
        "MESSAGE": message,
        "_TRANSPORT": "kernel",
    });
    if let Some(device) = device {
        record["_KERNEL_DEVICE"] = json!(format!("+pci:{device}"));
    }
    format!("{record}\n")
}

fn events_of(lines: &[String], devices: &[GpuDevice]) -> Vec<Event> {
    ordered(parse_events(lines.concat().as_bytes(), devices, &mut BTreeSet::new()))
}

fn journal(output: &str) -> ChildResult {
    ChildResult {
        outcome: ChildOutcome::Exited(0),
        output: output.as_bytes().to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

fn text_of(out: &[Produced]) -> String {
    String::from_utf8(out[0].data.clone()).unwrap()
}

fn run(lines: &[String], loads: Option<&Loads>) -> String {
    let first = journal(&lines.concat());
    let out = history_with(HISTORY_PATH, &[device()], 30, &first, loads, MATCHED_MAX);
    assert_eq!(out[0].status, Status::Collected, "{}", out[0].reason);
    text_of(&out)
}

fn result_line(text: &str) -> &str {
    text.lines().find_map(|l| l.strip_prefix("result: ")).unwrap()
}

#[test]
fn each_kind_matches_the_text_the_kernel_prints() {
    // The file of Linux v7.4-rc7 each text comes from; "GT0: " is the prefix of xe_gt_*().
    let cases = [
        // drivers/gpu/drm/xe/xe_pagefault.c: xe_log_err_info(pf->gt, PAGEFAULT, err, "Unsuccessful response\n")
        ("SIGID=5 (-EACCES) GT0: Unsuccessful response", Kind::PageFault),
        // drivers/gpu/drm/xe/xe_guc_submit.c
        ("GT0: Engine memory CAT error: class=rcs, logical_mask: 0x1, guc_id=3", Kind::CatError),
        ("GT0: Engine memory CAT error [2]: class=ccs, logical_mask: 0x1, guc_id=3", Kind::CatError),
        ("GT0: Memory CAT error reported by GuC!", Kind::CatError),
        // drivers/gpu/drm/xe/xe_guc_submit.c
        ("GT0: Timedout job: seqno=7, lrc_seqno=7, guc_id=3, flags=0x0 in glxgears [4242]", Kind::JobTimeout),
        // drivers/gpu/drm/i915/i915_gpu_error.c, error_msg()
        ("GPU HANG: ecode 12:1:85dffffb, in glxgears [4242]", Kind::JobTimeout),
        // drivers/gpu/drm/xe/xe_guc_submit.c
        ("GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23", Kind::EngineReset),
        // drivers/gpu/drm/i915/gt/intel_reset.c
        ("i915 0000:00:02.0: [drm] Resetting rcs'0 for stopped heartbeat on rcs'0", Kind::EngineReset),
        ("i915 0000:00:02.0: [drm] GT0: Resetting chip for stopped heartbeat on rcs'0", Kind::GpuReset),
        ("glxgears[4242] context reset due to GPU hang", Kind::EngineReset),
        // drivers/gpu/drm/xe/xe_devcoredump.c
        ("[drm] Xe device coredump has been created", Kind::Coredump),
        // drivers/gpu/drm/i915/i915_gpu_error.c
        ("[drm] GPU error state saved to /sys/class/drm/card0/error", Kind::Coredump),
        // drivers/gpu/drm/drm_drv.c, drm_dev_wedged_event()
        ("[drm] device wedged, needs recovery", Kind::Wedged),
        ("[drm] device wedged, but no recovery needed", Kind::Wedged),
        // drivers/gpu/drm/xe/xe_device.c: xe_log_err_fatal(xe, WEDGED, -EIO, "Device declared wedged!\n")
        ("SIGID=1 FATAL (-EIO) Device declared wedged!", Kind::Wedged),
        // drivers/pci/pcie/err.c
        ("device recovery successful", Kind::PciRecovery),
        ("device recovery failed", Kind::PciRecovery),
        ("can't recover (no error_detected callback)", Kind::PciRecovery),
        ("subordinate device reset failed", Kind::PciRecovery),
        // drivers/gpu/drm/xe/xe_pci_error.c
        ("[drm] PCI error: detected state = 2", Kind::PciRecovery),
        ("[drm] PCI error: slot reset", Kind::PciRecovery),
        ("SIGID=9 FATAL (-EIO) Cannot re-enable PCI device after reset", Kind::PciRecovery),
        // drivers/gpu/drm/xe/xe_guc.c
        (
            "GT0: load failed: status: Reset = 0, BootROM = 0x50, UKernel = 0x00, MIA = 0x00, Auth = 0x01",
            Kind::GucFailure,
        ),
        ("GT0: load failed: status = 0x8002F034, time = 4ms, freq = 300MHz (req 300MHz)", Kind::GucFailure),
        ("GT0: GuC reset timed out, GDRST=0x1", Kind::GucFailure),
        ("GT0: firmware signature verification failed", Kind::GucFailure),
        // drivers/gpu/drm/xe/xe_guc_ct.c
        ("GT0: Timed out wait for G2H, fence 12, action 1007, done no", Kind::GucFailure),
        ("GT0: G2H channel broken on read, origin=0, reset required", Kind::GucFailure),
        ("GT0: CTB receive failed (-EPIPE)", Kind::GucFailure),
        // drivers/gpu/drm/i915/gt/uc/intel_uc.c
        ("GuC initialization failed -ENXIO", Kind::GucFailure),
        // drivers/gpu/drm/xe/xe_guc.c:781 and 849
        ("xe 0000:03:00.0: [drm] GT0: GuC init failed with -ETIMEDOUT", Kind::GucFailure),
        // drivers/gpu/drm/drm_drv.c, drm_dev_register(): DRM_INFO, so printed without a device
        ("[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0", Kind::DriverLoad),
        ("[drm] Initialized i915 1.6.0 for 0000:00:02.0 on minor 0", Kind::DriverLoad),
    ];
    for (message, kind) in cases {
        assert_eq!(classify(message), Some(kind), "{message}");
    }
    for message in [
        "GT0: GuC firmware version 70.49.4",
        "AER: Corrected error message received",
        // Resetting is not enough: the i915 formats name an engine, or the chip.
        "pcieport 0000:00:01.0: Resetting secondary bus for 0000:03:00.0",
        "xe 0000:03:00.0: [drm] Resetting something for a reason",
        "",
    ] {
        assert_eq!(classify(message), None, "{message}");
    }
}

#[test]
fn a_sigid_is_the_number_after_the_token() {
    // drivers/gpu/drm/xe/xe_log.c, __xe_log_emit(): "SIGID=<n>" then the optional severity.
    assert_eq!(sigid("SIGID=104 FATAL (-EPROTO) Invalid GuC reply"), Some(104));
    assert_eq!(sigid("[drm] *ERROR* SIGID=106 (-ETIMEDOUT) Engine 'rcs0' hung"), Some(106));
    assert_eq!(sigid("SIGID=7"), Some(7));
    assert_eq!(sigid("SIGID= none"), None);
    assert_eq!(sigid("no token"), None);
    assert_eq!(sigid("SIGID=99999999999"), None);
}

#[test]
fn the_window_is_thirty_days_or_the_longer_since() {
    assert_eq!(window_days(None), 30);
    assert_eq!(window_days(Some(Duration::from_hours(1))), 30);
    assert_eq!(window_days(Some(Duration::from_hours(30 * 24))), 30);
    assert_eq!(window_days(Some(Duration::from_secs(45 * 86_400 + 1))), 46);
    assert_eq!(window_days(Some(Duration::from_hours(30 * 24) + Duration::from_secs(1))), 31);
    assert_eq!(window_days(Some(Duration::from_hours(100_000 * 24))), 3650);
}

#[test]
fn the_query_matches_the_gpu_and_every_bridge_above_it_once() {
    let second =
        gpu("0000:04:00.0", "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:02:02.0/0000:04:00.0");
    let argv = history_argv(&[device(), second], 30);
    assert_eq!(argv[..2], ["journalctl", "--since=-30d"]);
    assert!(argv.contains(&"-o".to_owned()) && argv.contains(&"json".to_owned()));
    let matches: Vec<&str> =
        argv.iter().filter(|a| a.starts_with("_KERNEL_DEVICE=")).map(String::as_str).collect();
    assert_eq!(
        matches,
        [
            "_KERNEL_DEVICE=+pci:0000:03:00.0",
            "_KERNEL_DEVICE=+pci:0000:02:01.0",
            "_KERNEL_DEVICE=+pci:0000:01:00.0",
            "_KERNEL_DEVICE=+pci:0000:00:01.0",
            "_KERNEL_DEVICE=+pci:0000:04:00.0",
            "_KERNEL_DEVICE=+pci:0000:02:02.0",
        ]
    );
    assert_eq!(history_argv(&[device()], 46)[1], "--since=-46d");
}

#[test]
fn driver_loads_are_found_by_their_text() {
    let argv = loads_argv(30);
    assert!(argv.contains(&"_TRANSPORT=kernel".to_owned()));
    assert!(argv.contains(&"--grep=Initialized (xe|i915) ".to_owned()));
    assert!(argv.contains(&"--since=-30d".to_owned()));
}

#[test]
fn entries_are_read_from_strings_and_byte_arrays_and_notes_are_skipped() {
    let bytes: Vec<u32> = "GT0: Timedout job: seqno=1".bytes().map(u32::from).collect();
    let output = format!(
        "-- Journal begins at Mon --\n{}{}\nnot json {{\n{}{}",
        entry(1, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
        json!({"__REALTIME_TIMESTAMP": "5", "_BOOT_ID": BOOT_B, "MESSAGE": bytes, "_KERNEL_DEVICE": "+pci:0000:03:00.0"}),
        json!({"_BOOT_ID": BOOT_A, "MESSAGE": "SIGID=1 no time stamp"}),
        entry(2, BOOT_A, Some(GPU), "GT0: ordinary line that is not an event"),
    );
    let mut boots = BTreeSet::new();
    let got = parse_events(output.as_bytes(), &[device()], &mut boots);
    // Only the entries with a kind or a SIGID are kept; every boot is counted.
    assert_eq!(got.len(), 2, "{got:?}");
    assert_eq!(got[0].kind, Some(Kind::Coredump));
    assert_eq!(got[0].device, addr(GPU));
    assert_eq!(got[0].time_us, T0 + 1_000_000);
    assert_eq!(got[1].message, "GT0: Timedout job: seqno=1");
    assert_eq!(got[1].boot, BOOT_B);
    assert_eq!(boots.len(), 2);
}

#[test]
fn a_cut_last_line_and_a_byte_array_message_work_in_a_full_run() {
    let bytes: Vec<u32> = "GT0: Timedout job: seqno=1".bytes().map(u32::from).collect();
    let cut = entry(9, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created");
    let output = format!(
        "{}{}\n{}",
        entry(1, BOOT_A, Some(GPU), "[drm] device wedged, needs recovery"),
        json!({"__REALTIME_TIMESTAMP": (T0 + 5_000_000).to_string(), "_BOOT_ID": BOOT_A, "MESSAGE": bytes, "_KERNEL_DEVICE": "+pci:0000:03:00.0"}),
        &cut[..cut.len() / 2],
    );
    let text = run(&[format!("{output}\n")], None);
    assert_eq!(
        result_line(&text),
        "2 events on 1 GPUs over 1 boots in 30 days; flagged: 0000:03:00.0 error-without-fault 2026-12-10; 0000:03:00.0 wedged 2026-12-10"
    );
    assert!(text.contains("job-timeout boot 01234567 GT0: Timedout job: seqno=1\n"), "{text}");
}

#[test]
fn newest_first_output_gives_the_same_history() {
    let lines = [
        entry(1, BOOT_A, Some(GPU), "[drm] device wedged, needs recovery"),
        entry(5, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(90_000, BOOT_B, Some(GPU), "[drm] Xe device coredump has been created"),
    ];
    let forward = run(&lines, None);
    let mut reversed = lines.to_vec();
    reversed.reverse();
    let backward = run(&reversed, None);
    assert_eq!(forward, backward);
    // The matched lines run oldest first.
    let matched: Vec<&str> = forward.lines().skip_while(|l| !l.starts_with("Matched")).skip(1).collect();
    assert!(matched[0].contains("wedged") && matched[2].contains("coredump"), "{matched:?}");
    assert!(history_argv(&[device()], 30).contains(&"--reverse".to_owned()));
}

#[test]
fn a_bridge_entry_belongs_to_the_gpus_below_it() {
    let other = gpu("0000:81:00.0", "/sys/devices/pci0000:80/0000:80:01.0/0000:81:00.0");
    let lines = [
        entry(1, BOOT_A, Some(BRIDGE), "device recovery failed"),
        entry(2, BOOT_A, Some("0000:80:01.0"), "device recovery successful"),
        entry(3, BOOT_A, Some("0000:ff:00.0"), "device recovery successful"),
        entry(4, BOOT_A, None, "device recovery successful"),
    ];
    let events = events_of(&lines, &[device(), other]);
    assert_eq!(events.len(), 2);
    assert_eq!((events[0].device, events[0].gpus.clone()), (addr(BRIDGE), vec![addr(GPU)]));
    assert_eq!(
        (events[1].device, events[1].gpus.clone()),
        (addr("0000:80:01.0"), vec![addr("0000:81:00.0")])
    );
}

#[test]
fn a_bridge_shared_by_two_gpus_counts_for_both() {
    let second =
        gpu("0000:04:00.0", "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:02:02.0/0000:04:00.0");
    let lines = [entry(1, BOOT_A, Some("0000:01:00.0"), "device recovery failed")];
    let events = events_of(&lines, &[device(), second]);
    assert_eq!(events[0].gpus, [addr(GPU), addr("0000:04:00.0")]);
}

#[test]
fn a_driver_load_is_attributed_by_the_address_in_its_text() {
    let lines = [
        entry(1, BOOT_A, None, "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0"),
        entry(2, BOOT_A, None, "[drm] Initialized xe 1.1.0 for 0000:44:00.0 on minor 1"),
        entry(3, BOOT_A, None, "[drm] Initialized vgem 1.0.0 for virtual device on minor 2"),
        entry(4, BOOT_A, None, "GT0: Timedout job: seqno=1"),
    ];
    let events = events_of(&lines, &[device()]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, Some(Kind::DriverLoad));
    assert_eq!(events[0].gpus, [addr(GPU)]);
}

#[test]
fn identical_lines_from_both_runs_count_once() {
    let line = entry(1, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created");
    let events = events_of(&[line.clone(), line], &[device()]);
    assert_eq!(events.len(), 1);
}

#[test]
fn events_of_one_gpu_less_than_a_minute_apart_make_an_episode() {
    let lines = [
        entry(0, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(30, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(
            89,
            BOOT_A,
            Some(GPU),
            "GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23",
        ),
        entry(
            149,
            BOOT_A,
            Some(GPU),
            "GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23",
        ),
        entry(10, BOOT_A, Some(GPU), "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0"),
    ];
    let events = events_of(&lines, &[device()]);
    let sizes: Vec<usize> = episodes(&events).iter().map(|e| e.events.len()).collect();
    // The gaps are 30 s and 59 s; 60 s is not less than 60 s, so the last reset starts another.
    assert_eq!(sizes, [3, 1]);
}

#[test]
fn the_episode_gap_is_exactly_sixty_seconds() {
    let reset = "GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23";
    let at = |micros: u64| {
        let mut a = entry(0, BOOT_A, Some(GPU), reset);
        a.push_str(
            &entry(0, BOOT_A, Some(GPU), reset).replace(&(T0).to_string(), &(T0 + micros).to_string()),
        );
        events_of(&[a], &[device()])
    };
    let sizes = |events: &[Event]| episodes(events).iter().map(|e| e.events.len()).collect::<Vec<_>>();
    assert_eq!(sizes(&at(59_999_000)), [2]);
    assert_eq!(sizes(&at(60_000_000)), [1, 1]);
}

#[test]
fn a_fault_in_an_earlier_episode_does_not_explain_a_later_error() {
    let lines = [
        entry(0, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(10, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(
            2 * 86_400,
            BOOT_A,
            Some(GPU),
            "GT0: Timedout job: seqno=9, lrc_seqno=9, guc_id=3, flags=0x0 in x [1]",
        ),
    ];
    let events = events_of(&lines, &[device()]);
    let found = episodes(&events);
    let flagged: Vec<String> = flags(&events, &found).iter().map(ToString::to_string).collect();
    assert_eq!(flagged, ["0000:03:00.0 error-without-fault 2026-12-12"]);
}

#[test]
fn the_utc_day_rolls_over_at_midnight() {
    // T0 is 12:00:00; 11:59:59 later is 23:59:59 on the same day.
    let lines = [
        entry(43_199, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
        entry(43_200, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
    ];
    let text = run(&lines, None);
    assert!(text.contains("  2026-12-10  ") && text.contains("  2026-12-11  "), "{text}");
    assert!(text.contains("2026-12-10T23:59:59.000Z") && text.contains("2026-12-11T00:00:00.000Z"), "{text}");
}

#[test]
fn a_chain_of_gpu_events_is_one_episode_per_gap() {
    let lines = [
        entry(
            0,
            BOOT_A,
            Some(GPU),
            "i915 0000:00:02.0: [drm] Resetting rcs'0 for stopped heartbeat on rcs'0",
        ),
        entry(
            5,
            BOOT_A,
            Some(GPU),
            "i915 0000:00:02.0: [drm] GT0: Resetting chip for stopped heartbeat on rcs'0",
        ),
    ];
    let text = run(&lines, None);
    assert!(text.contains("2 events: engine-reset x1, gpu-reset x1; error without"), "{text}");
}

#[test]
fn an_error_after_a_page_fault_is_explained_and_a_lone_one_is_flagged() {
    let lines = [
        entry(0, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(10, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(
            4000,
            BOOT_A,
            Some(GPU),
            "GT0: Timedout job: seqno=9, lrc_seqno=9, guc_id=3, flags=0x0 in x [1]",
        ),
        entry(
            8000,
            BOOT_A,
            Some(GPU),
            "GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23",
        ),
        entry(
            8010,
            BOOT_A,
            Some(GPU),
            "GT0: Engine memory CAT error: class=rcs, logical_mask: 0x1, guc_id=3",
        ),
    ];
    let events = events_of(&lines, &[device()]);
    let found = episodes(&events);
    let unexplained: Vec<bool> = found.iter().map(Episode::unexplained_error).collect();
    // A CAT error after the reset does not explain it.
    assert_eq!(unexplained, [false, true, true]);
    let flagged: Vec<String> = flags(&events, &found).iter().map(ToString::to_string).collect();
    assert_eq!(flagged, ["0000:03:00.0 error-without-fault 2026-12-10"]);
}

#[test]
fn the_result_line_counts_and_flags() {
    let lines = [
        entry(0, BOOT_A, None, "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0"),
        entry(5, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(7, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
        entry(90_000, BOOT_B, Some(BRIDGE), "device recovery failed"),
        entry(90_100, BOOT_B, Some(GPU), "SIGID=1 FATAL (-EIO) Device declared wedged!"),
        entry(90_200, BOOT_B, Some(ROOT_PORT), "pcieport 0000:00:01.0: unrelated"),
    ];
    let text = run(&lines, None);
    assert_eq!(
        result_line(&text),
        "5 events on 1 GPUs over 2 boots in 30 days; flagged: \
         0000:03:00.0 pci-recovery 2026-12-11; 0000:03:00.0 wedged 2026-12-11"
    );
    assert!(text.contains("SIGID counts (the numbers as the driver prints them): 1 x1, 5 x1"), "{text}");
    // The one-line result block comes first, so that results.txt picks it up.
    assert_eq!(crate::bundle::results::result_lines(text.as_bytes()).len(), 1);
}

#[test]
fn nothing_found_is_a_result() {
    let first = journal("");
    let out = history_with(HISTORY_PATH, &[device()], 30, &first, None, MATCHED_MAX);
    assert_eq!(out[0].status, Status::Collected);
    let text = text_of(&out);
    assert_eq!(result_line(&text), "0 events on 0 GPUs over 0 boots in 30 days; flagged: none");
    assert!(text.contains("Events per GPU and UTC day\n(none)\n"), "{text}");
    assert!(text.contains("Matched lines: time, device, kind, boot, message\n(none)\n"), "{text}");
}

#[test]
fn the_table_counts_by_gpu_day_and_kind() {
    let lines = [
        entry(0, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(1, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(2, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(86_400, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
    ];
    let text = run(&lines, None);
    let table: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "0000:03:00.0")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .collect();
    assert_eq!(
        table,
        [
            "  day         page-fault  cat-error  job-timeout  engine-reset  gpu-reset  coredump  wedged  pci-recovery  guc-failure  driver-load",
            "  2026-12-10           2          -            1             -          -         -       -             -            -            -",
            "  2026-12-11           -          -            -             -          -         1       -             -            -            -",
            "  SIGID counts (the numbers as the driver prints them): 5 x2",
        ],
        "{text}"
    );
}

#[test]
fn episodes_are_listed_with_their_kinds() {
    let lines = [
        entry(0, BOOT_A, Some(GPU), "SIGID=5 (-EACCES) GT0: Unsuccessful response"),
        entry(20, BOOT_A, Some(GPU), "GT0: Timedout job: seqno=1, lrc_seqno=1, guc_id=3, flags=0x0 in x [1]"),
        entry(
            5000,
            BOOT_A,
            Some(GPU),
            "GT0: Engine reset: engine_class=rcs, logical_mask: 0x1, guc_id=3, state=0x23",
        ),
        entry(9000, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"),
    ];
    let text = run(&lines, None);
    assert!(
        text.contains(
            "0000:03:00.0 2026-12-10T12:00:00.000Z for 20 s, 2 events: page-fault x1, job-timeout x1\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "0000:03:00.0 2026-12-10T13:23:20.000Z for 0 s, 1 events: engine-reset x1; \
             error without a page fault or CAT error before it\n"
        ),
        "{text}"
    );
    // A lone coredump is not an episode worth a line.
    assert!(!text.contains("2026-12-10T14:30:00.000Z for"), "{text}");
}

#[test]
fn the_matched_lines_keep_the_newest_within_the_cap() {
    let lines: Vec<String> = (0..10)
        .map(|n| entry(n, BOOT_A, Some(GPU), &format!("[drm] Xe device coredump has been created {n}")))
        .collect();
    let events = events_of(&lines, &[device()]);
    let (all, omitted) = matched_lines(&events, Bytes::mib(1));
    assert_eq!((all.lines().count(), omitted), (10, 0));
    let line_len = all.lines().next().unwrap().len() as u64 + 1;
    let (some, omitted) = matched_lines(&events, Bytes(line_len * 3 + 1));
    assert_eq!(omitted, 7);
    assert!(some.lines().next().unwrap().ends_with("created 7"), "{some}");
    assert!(some.lines().last().unwrap().ends_with("created 9"), "{some}");
    let (none, omitted) = matched_lines(&events, Bytes(1));
    assert_eq!((none.as_str(), omitted), ("", 10));
}

#[test]
fn a_multi_line_message_is_one_matched_line() {
    let message = "GT0: Timedout job: seqno=1\n\tASID: 3\n\tFaulted Address: 0x1000\n";
    let text = run(&[entry(0, BOOT_A, Some(GPU), message)], None);
    assert!(
        text.contains("0000:03:00.0 job-timeout boot 01234567 GT0: Timedout job: seqno=1 | ASID: 3 | Faulted Address: 0x1000\n"),
        "{text}"
    );
}

fn loads(outcome: ChildOutcome, output: &str) -> Loads {
    let run = ChildResult {
        outcome,
        output: output.as_bytes().to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    Loads::Run(run, LOADS_TIMEOUT)
}

const COREDUMP: &str = "[drm] Xe device coredump has been created";

#[test]
fn a_failed_driver_load_search_is_said() {
    let line = [entry(0, BOOT_A, Some(GPU), COREDUMP)];
    let text = run(&line, Some(&loads(ChildOutcome::TimedOut, "")));
    assert!(
        text.contains("Driver loads were not collected: journalctl did not finish within 20 s.\n"),
        "{text}"
    );
    let found = loads(
        ChildOutcome::Exited(0),
        &entry(0, BOOT_B, None, "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0"),
    );
    let text = run(&[entry(1, BOOT_A, Some(GPU), COREDUMP)], Some(&found));
    assert!(!text.contains("not collected"), "{text}");
    assert!(result_line(&text).starts_with("2 events on 1 GPUs over 2 boots"), "{text}");
}

#[test]
fn a_search_without_a_match_is_not_a_failure_but_a_rejected_one_is() {
    let line = [entry(0, BOOT_A, Some(GPU), COREDUMP)];
    // journalctl exits 1 with no output when nothing matches.
    let text = run(&line, Some(&loads(ChildOutcome::Exited(1), "")));
    assert!(!text.contains("not collected"), "{text}");
    let text =
        run(&line, Some(&loads(ChildOutcome::Exited(1), "Compiled without pattern matching support\n")));
    assert!(
        text.contains(
            "Driver loads were not collected: journalctl could not search (Compiled without pattern matching support).\n"
        ),
        "{text}"
    );
    let text = run(&line, Some(&loads(ChildOutcome::Exited(2), "")));
    assert!(text.contains("could not search (exit code 2)"), "{text}");
}

#[test]
fn the_driver_load_search_gets_only_the_time_left() {
    assert_eq!(loads_budget(Duration::ZERO), Some(LOADS_TIMEOUT));
    // 60 s row, minus 3 s overrun and 5 s allowance, minus what the first run took.
    assert_eq!(loads_budget(Duration::from_secs(35)), Some(Duration::from_secs(17)));
    assert_eq!(loads_budget(Duration::from_secs(47)), Some(Duration::from_secs(5)));
    assert_eq!(loads_budget(Duration::from_secs(48)), None);
    assert_eq!(loads_budget(Duration::from_secs(100)), None);
    let text = run(
        &[entry(0, BOOT_A, Some(GPU), COREDUMP)],
        Some(&Loads::Skipped("too little of the row's time was left".to_owned())),
    );
    assert!(
        text.contains("Driver loads were not collected: too little of the row's time was left.\n"),
        "{text}"
    );
    // The runs and the margins fit in the row.
    let after_first = QUERY_TIMEOUT + OVERRUN;
    assert!(after_first + loads_budget(after_first).unwrap() + OVERRUN + PARSE_ALLOWANCE <= ROW_TIMEOUT);
}

#[test]
fn a_journal_that_cannot_answer_says_why() {
    let run_with = |outcome, output: &str| {
        let first = ChildResult {
            outcome,
            output: output.as_bytes().to_vec(),
            truncated: false,
            elapsed: Duration::ZERO,
        };
        let out = history_with(HISTORY_PATH, &[device()], 30, &first, None, MATCHED_MAX);
        assert_eq!(out.len(), 1);
        (out[0].status, out[0].reason.clone())
    };
    assert_eq!(
        run_with(ChildOutcome::NotFound, ""),
        (Status::Skipped, "journalctl not installed".to_owned())
    );
    assert_eq!(
        run_with(ChildOutcome::TimedOut, ""),
        (Status::Skipped, "journalctl did not finish within 35 s".to_owned())
    );
    assert_eq!(
        run_with(
            ChildOutcome::Exited(0),
            "Hint: You are currently not seeing messages from other users and the system.\n"
        ),
        (Status::Skipped, needs_text(Gate::KernelLog))
    );
    assert_eq!(
        run_with(ChildOutcome::Exited(1), "Failed to open journal: Permission denied\n"),
        (Status::Skipped, needs_text(Gate::KernelLog))
    );
    assert_eq!(
        run_with(ChildOutcome::Exited(1), "No journal files were found.\n"),
        (Status::Skipped, "no persistent journal".to_owned())
    );
    assert_eq!(
        run_with(ChildOutcome::Exited(1), "Failed to parse timestamp: -99999999d\n"),
        (Status::Skipped, "journalctl failed: Failed to parse timestamp: -99999999d".to_owned())
    );
    assert_eq!(gpu_history(HISTORY_PATH, &[], None, Profile::Default)[0].reason, "no GPU found");
}

#[test]
fn output_cut_by_the_size_cap_is_marked() {
    let mut first = journal(&entry(0, BOOT_A, Some(GPU), "[drm] Xe device coredump has been created"));
    first.truncated = true;
    let out = history_with(HISTORY_PATH, &[device()], 30, &first, None, MATCHED_MAX);
    assert_eq!(out[0].status, Status::Truncated);
    assert!(out[0].reason.starts_with("larger than the size cap: the newest 32 MiB"), "{}", out[0].reason);
    assert!(out[0].via.starts_with("journalctl --since=-30d "), "{}", out[0].via);
}

#[test]
fn many_flags_are_cut_in_the_result_line() {
    let lines: Vec<String> = (0..15)
        .map(|n| entry(n * 86_400, BOOT_A, Some(GPU), "[drm] device wedged, needs recovery"))
        .collect();
    let text = run(&lines, None);
    let result = result_line(&text);
    assert!(result.starts_with(
        "15 events on 1 GPUs over 1 boots in 30 days; flagged: 0000:03:00.0 wedged 2026-12-10;"
    ));
    assert!(result.ends_with("; and 5 more"), "{result}");
}
