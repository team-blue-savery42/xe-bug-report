// SPDX-License-Identifier: MIT
//! Unit tests for `src/bundle/timeline.rs`. The entries are as the sources write them; the
//! devcoredump and error state headers follow `xe_devcoredump.c` and `i915_gpu_error.c`.

use std::time::Duration;

use super::*;

/// 2026-11-10T14:28:03Z.
const T0: i64 = 1_794_320_883 * MICROS;

fn at(micros: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_micros(micros.unsigned_abs())
}

fn lines(text: &str) -> Vec<&str> {
    text.lines().skip_while(|l| !l.is_empty()).skip(1).collect()
}

#[test]
fn utc_times_parse_with_fractions_and_zones() {
    assert_eq!(parse_utc("2026-11-10T14:28:03Z"), Some(T0));
    assert_eq!(parse_utc("2026-11-10T14:28:03.25Z"), Some(T0 + 250_000));
    assert_eq!(parse_utc("2026-11-10T09:28:03.1234567-05:00"), Some(T0 + 123_456));
    assert_eq!(parse_utc("2026-11-10T15:28:03+0100"), Some(T0));
    assert_eq!(parse_utc("1969-12-31T23:59:59Z"), Some(-MICROS));
    assert_eq!(parse_utc("2024-02-29T00:00:00Z"), Some(1_709_164_800 * MICROS));
    for bad in
        ["2026-11-10T14:28:03", "2026-13-10T14:28:03Z", "2026-11-10 14:28:03Z", "2026-11-10T14:28:03.Z", "x"]
    {
        assert_eq!(parse_utc(bad), None, "{bad}");
    }
}

#[test]
fn relative_times_use_the_two_largest_units() {
    assert_eq!(relative(0), "0");
    assert_eq!(relative(-999_999), "0");
    assert_eq!(relative(-12 * MICROS), "-12s");
    assert_eq!(relative(-185 * MICROS), "-3m05s");
    assert_eq!(relative(-(7 * 3600 + 44 * 60) * MICROS), "-7h44m");
    assert_eq!(relative(-(42 * 3600) * MICROS), "-1d18h");
    assert_eq!(relative(5 * MICROS), "+5s");
}

#[test]
fn kernel_lines_give_their_stamp_wall_time_and_message() {
    assert_eq!(
        parse_kernel_line("[   12.345678] 2026-11-10T14:28:03.000Z xe 0000:03:00.0: [drm] GT0: reset"),
        Some((12_345_678, Some(T0), "xe 0000:03:00.0: [drm] GT0: reset"))
    );
    assert_eq!(
        parse_kernel_line("[    1.500000] PM: suspend exit"),
        Some((1_500_000, None, "PM: suspend exit"))
    );
    assert_eq!(parse_kernel_line("[    0.000000] - no times"), Some((0, None, "no times")));
    assert_eq!(parse_kernel_line("-- next boot --"), None);
}

// Kernel logs exist only in Linux bundles, and only Linux builds have the extract's matchers
// that pick their GPU lines.
#[cfg(target_os = "linux")]
#[test]
fn gpu_kernel_lines_milestones_and_the_previous_boot_end_are_kept() {
    let mut timeline = Timeline::new(&["0000:03:00.0".to_owned()]);
    timeline.observe(
        "kernel/kmsg-prev-boot.txt",
        b"[  100.000000] 2026-11-09T10:00:00.000Z usb 1-1: new device\n",
    );
    timeline.observe(
        "kernel/kmsg.txt",
        concat!(
            "[    0.000000] 2026-11-10T14:00:00.000Z Linux version 7.3.5 (builder) #1\n",
            "[    5.000000] 2026-11-10T14:00:05.000Z [drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0\n",
            "[    6.000000] 2026-11-10T14:00:06.000Z usb 1-2: new device\n",
            "[ 1000.000000] 2026-11-10T14:16:40.000Z xe 0000:03:00.0: [drm] *ERROR* GT0: GuC engine reset request failed\n",
            // A memory report: its stack says nothing on its own, so none of it is an event.
            "[ 1100.000000] 2026-11-10T14:18:20.000Z kswapd0: page allocation failure: order:0\n",
            "[ 1100.000001] 2026-11-10T14:18:20.000Z Call Trace:\n",
            "[ 1100.000002] 2026-11-10T14:18:20.000Z RIP: 0033:0x7f3ff6ab59e2\n",
            "[ 1100.000003] 2026-11-10T14:18:20.000Z Modules linked in: xe i915 drm_buddy\n",
            // The kernel prints a crash's RIP again after the trace: one event.
            "[ 1200.000000] 2026-11-10T14:20:00.000Z RIP: 0010:intel_pmt_read+0x52/0x110 [pmt_class]\n",
            "[ 1200.000100] 2026-11-10T14:20:00.000Z RIP: 0010:intel_pmt_read+0x52/0x110 [pmt_class]\n",
        )
        .as_bytes(),
    );
    let (text, result) = timeline.finish(at(T0));
    let body = lines(&text);
    assert_eq!(body.len(), 6, "{text}");
    assert!(body[0].contains("previous boot: last kernel line  (kernel/kmsg-prev-boot.txt:1)"), "{text}");
    assert!(
        body[1]
            .starts_with(" 2026-11-10T14:00:00.000Z  -28m03s  boot: 7.3.5 (builder) #1  (kernel/kmsg.txt:1)"),
        "{text}"
    );
    assert!(body[2].contains("[drm] Initialized xe 1.1.0"), "{text}");
    assert!(body[3].contains("GuC engine reset request failed  (kernel/kmsg.txt:4)"), "{text}");
    assert!(
        body[4].contains("RIP: 0010:intel_pmt_read+0x52/0x110 [pmt_class]  (kernel/kmsg.txt:9)"),
        "{text}"
    );
    assert!(body[5].ends_with("collection started  (manifest.json)"), "{text}");
    assert_eq!(result, "6 events, 2 GPU errors; first 2026-11-10T14:16:40.000Z (-11m23s), last -8m03s");
}

/// A `/dev/kmsg` log (stamps only) of a boot 1000 s old with clocks read at `T0`.
#[cfg(target_os = "linux")]
fn ring_timeline(suspends: u32, suspended_s: u64, log: &str) -> (String, String) {
    let mut timeline = Timeline::new(&[]);
    timeline.observe(
        "system/clocks.txt",
        format!(
            "realtime seconds: {}.000000\nmonotonic: 1000.000000 s\nboottime: {}.000000 s\nsuspends this boot: {suspends}\nlocal offset: +00:00\n",
            T0 / MICROS,
            1000 + suspended_s
        )
        .as_bytes(),
    );
    timeline.observe("kernel/kmsg.txt", log.as_bytes());
    timeline.finish(at(T0))
}

#[cfg(target_os = "linux")]
const RING: &str = "[  100.000000] xe 0000:03:00.0: [drm] *ERROR* before\n\
[  500.000000] PM: suspend exit\n\
[  900.000000] xe 0000:03:00.0: [drm] *ERROR* after\n";

#[cfg(target_os = "linux")]
#[test]
fn ring_stamps_are_mapped_exactly_without_or_with_one_known_suspend() {
    let (text, _) = ring_timeline(0, 0, RING);
    assert!(
        text.contains(" 2026-11-10T14:13:03.000Z  -15m00s  xe 0000:03:00.0: [drm] *ERROR* before"),
        "{text}"
    );
    assert!(
        text.contains(" 2026-11-10T14:26:23.000Z   -1m40s  xe 0000:03:00.0: [drm] *ERROR* after"),
        "{text}"
    );
    assert!(
        text.contains("# kernel/kmsg.txt has printk stamps only (read from /dev/kmsg); its 3 lines"),
        "{text}"
    );
    // One suspend of 60 s that ended at 500 s: what came before it happened 60 s earlier.
    let (text, _) = ring_timeline(1, 60, RING);
    assert!(
        text.contains(" 2026-11-10T14:12:03.000Z  -16m00s  xe 0000:03:00.0: [drm] *ERROR* before"),
        "{text}"
    );
    assert!(
        text.contains(" 2026-11-10T14:26:23.000Z   -1m40s  xe 0000:03:00.0: [drm] *ERROR* after"),
        "{text}"
    );
    assert!(!text.lines().any(|l| l.starts_with('~')), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn ring_stamps_before_an_unknown_resume_are_marked_approximate() {
    let (text, _) = ring_timeline(3, 60, RING);
    assert!(
        text.contains("~2026-11-10T14:13:03.000Z  -15m00s  xe 0000:03:00.0: [drm] *ERROR* before"),
        "{text}"
    );
    assert!(
        text.contains(" 2026-11-10T14:26:23.000Z   -1m40s  xe 0000:03:00.0: [drm] *ERROR* after"),
        "{text}"
    );
    assert!(
        text.contains("# 1 of them are from before a resume and marked ~: they may be up to 60 s too late"),
        "{text}"
    );
    let mut timeline = Timeline::new(&[]);
    timeline.observe("kernel/kmsg.txt", RING.as_bytes());
    let (text, result) = timeline.finish(at(T0));
    assert!(
        text.contains("# 3 kernel lines have the printk stamp only and system/clocks.txt is missing"),
        "{text}"
    );
    assert_eq!(result, "1 events, no GPU error");
}

#[test]
fn the_coredump_index_is_not_a_dump() {
    let mut timeline = Timeline::new(&[]);
    timeline.observe(
        "dumps/0000-03-00.0/devcoredump-index.txt",
        b"result: 1 device coredumps present, 0 created this boot and no longer present\n\
Snapshot time: 1794320800.123456789\n",
    );
    let (_, result) = timeline.finish(at(T0));
    assert_eq!(result, "1 events, no GPU error");
}

#[test]
fn dumps_and_crashes_carry_their_own_times() {
    let mut timeline = Timeline::new(&[]);
    timeline.observe(
        "dumps/0000-03-00.0/devcoredump-0.txt",
        b"**** Xe Device Coredump ****\nReason: Timedout job - seqno=12\nkernel: 7.3.5\nmodule: xe\n\
Snapshot time: 1794320800.123456789\nUptime: 1000.000000000\nProcess: llama-server [4242]\n",
    );
    timeline.observe(
        "dumps/0000-00-02.0/i915-error-state.txt",
        b"i915 GPU error state\nTime: 1794320700 s 5000 us\nBoottime: 900 s 0 us\nUptime: 10 s 0 us\n",
    );
    timeline.observe(
        "tools/coredumpctl.txt",
        b"TIME                            PID  UID  GID SIG     COREFILE EXE           SIZE\n\
Tue 2026-11-10 14:27:00 UTC    4242 1000 1000 SIGABRT present  llama-server  1.2M\n\
Tue 2026-11-10 09:00:00 EST    4243 1000 1000 SIGABRT present  old           1.2M\n",
    );
    let (text, _) = timeline.finish(at(T0));
    let body = lines(&text);
    assert!(
        body[0].starts_with(" 2026-11-10T14:25:00.005Z")
            && body[0].contains("i915 error state captured  (dumps/0000-00-02.0/i915-error-state.txt:2)"),
        "{text}"
    );
    assert!(
        body[1].starts_with(" 2026-11-10T14:26:40.123Z")
            && body[1].contains(
                "device coredump captured: Timedout job - seqno=12  (dumps/0000-03-00.0/devcoredump-0.txt:5)"
            ),
        "{text}"
    );
    assert!(body[2].contains("crash: llama-server SIGABRT (pid 4242)  (tools/coredumpctl.txt:2)"), "{text}");
    assert_eq!(body.len(), 4, "a row not in UTC is not used: {text}");
}

#[test]
fn windows_listings_reports_and_channels_become_events() {
    let system = "Event[0]:\n  Log Name: System\n  Source: Display\n  Date: 2026-11-10T09:20:00.000\n  Event ID: 4101\n\
  Task: N/A\n  Level: Warning\n  Description: \nDisplay driver igfx stopped responding and has successfully recovered.\n\n\
Event[1]\r\n  Source: Microsoft-Windows-Kernel-Power\r\n  Date: 2026-11-10T14:10:00.0000000Z\r\n  Event ID: 42\r\n\
  Level: Information\0\r\n  Opcode: Info\0\0\r\n  Description: \r\nThe system is entering sleep.\0\r\n\r\n\
Event[2]\r\n  Source: Microsoft-Windows-WHEA-Logger\r\n  Date: 2026-11-10T14:11:00.0000000Z\r\n  Event ID: 17\r\n\
  Level: Error\0\r\n  Description: \r\nA corrected hardware error has occurred.\0\r\n";
    let events = windows_events("kernel/system-events.txt", system, Some(-5 * 3600));
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].micros, parse_utc("2026-11-10T14:20:00Z").unwrap());
    assert_eq!(events[0].kind, Kind::GpuError);
    assert_eq!(
        events[0].text,
        "Display 4101 Warning: Display driver igfx stopped responding and has successfully recovered."
    );
    assert_eq!(events[0].origin, "kernel/system-events.txt:1");
    assert_eq!(events[1].kind, Kind::Milestone);
    assert_eq!(
        events[1].text,
        "Microsoft-Windows-Kernel-Power 42 Information: The system is entering sleep."
    );
    // wevtutil ends some values with NUL characters; they are dropped, and an error still counts.
    assert_eq!(events[2].kind, Kind::GpuError);
    assert_eq!(
        events[2].text,
        "Microsoft-Windows-WHEA-Logger 17 Error: A corrected hardware error has occurred."
    );
    // Without the local offset a date without a zone cannot be placed.
    assert_eq!(windows_events("kernel/system-events.txt", system, None).len(), 2);

    let app = "Event[0]:\n  Source: Application Error\n  Date: 2026-11-10T14:00:00.000Z\n  Event ID: 1000\n  Level: Error\n\
  Description: Faulting application name: app.exe\n";
    assert_eq!(windows_events("kernel/application-events.txt", app, None)[0].kind, Kind::Crash);

    let channels = "== Microsoft-Windows-DxgKrnl/Operational ==\n\
2026-11-10T09:25:00.1234567-05:00 1 Error Microsoft-Windows-DxgKrnl: adapter reset\n";
    let events = windows_events("kernel/graphics-channel-events.txt", channels, None);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].micros, parse_utc("2026-11-10T14:25:00.123456Z").unwrap());
    assert_eq!(events[0].kind, Kind::GpuError);

    let wer =
        "== ReportArchive\\Kernel_141_abc (modified 2026-11-10T14:21:00Z) ==\n  files: Report.wer 4 KiB\n";
    let events = windows_events("dumps/wer-kernel-reports.txt", wer, None);
    assert_eq!(events[0].text, "kernel report ReportArchive\\Kernel_141_abc");
    assert_eq!(events[0].origin, "dumps/wer-kernel-reports.txt:1");
}

#[test]
fn a_long_timeline_keeps_its_start_and_end() {
    let mut timeline = Timeline::new(&[]);
    let mut log = String::new();
    for i in 0..3000 {
        let _ = writeln!(
            log,
            "[{i:5}.000000] {} PM: suspend entry (s2idle)",
            format_time(T0 - (3000 - i) * MICROS)
        );
    }
    timeline.observe("kernel/kmsg.txt", log.as_bytes());
    let (text, result) = timeline.finish(at(T0));
    let body = lines(&text);
    assert_eq!(body.len(), EVENTS_MAX + 1);
    assert_eq!(body[HEAD_EVENTS], "... 1001 events left out ...");
    assert!(body.last().unwrap().ends_with("collection started  (manifest.json)"));
    assert_eq!(result, "3001 events, no GPU error");
    assert_eq!(
        parse_clocks("realtime: 2026-11-10T14:28:03.000000Z\nlocal offset: -05:00\n").realtime,
        Some(T0)
    );
}

/// The kernel messages of the run repeat the end of `kernel/kmsg.txt`; each event counts once.
#[cfg(target_os = "linux")]
#[test]
fn the_kernel_messages_of_the_run_add_only_what_the_log_lacks() {
    let mut timeline = Timeline::new(&[]);
    let error = "xe 0000:03:00.0: [drm] *ERROR* GT0: reset failed";
    // The journal's form: both clocks on each line.
    timeline.observe(
        "kernel/kmsg.txt",
        format!("[  900.000000] {} {error}\n", format_time(T0 - 100 * MICROS)).as_bytes(),
    );
    // The journal fallback of the run: the same line again, and a new one.
    timeline.observe(
        "kernel/kmsg-during.txt",
        format!(
            "result: 2 GPU error lines while collecting\n# note\n[  900.000000] {} {error}\n\
             [  905.500000] {} xe 0000:03:00.0: [drm] *ERROR* GT0: timeout\n",
            format_time(T0 - 100 * MICROS),
            format_time(T0 - 94_500_000),
        )
        .as_bytes(),
    );
    let (text, result) = timeline.finish(at(T0));
    let body = lines(&text);
    assert_eq!(body.iter().filter(|l| l.contains("reset failed")).count(), 1, "{text}");
    assert!(
        body.iter().any(|l| l.contains("timeout") && l.ends_with("(kernel/kmsg-during.txt:4)")),
        "{text}"
    );
    assert_eq!(result, "3 events, 2 GPU errors; first 2026-11-10T14:26:23.000Z (-1m40s), last -1m34s");
}

/// A ring line of the run has the printk stamp only, as in `kernel/kmsg.txt`: it is mapped with the
/// clocks, and the line the log has too is dropped.
#[cfg(target_os = "linux")]
#[test]
fn ring_lines_of_the_run_are_mapped_and_not_repeated() {
    let mut timeline = Timeline::new(&[]);
    timeline.observe(
        "system/clocks.txt",
        format!(
            "realtime seconds: {}.000000\nmonotonic: 1000.000000 s\nboottime: 1000.000000 s\nsuspends this boot: 0\n",
            T0 / MICROS
        )
        .as_bytes(),
    );
    timeline.observe("kernel/kmsg.txt", RING.as_bytes());
    timeline.observe(
        "kernel/kmsg-during.txt",
        b"result: 2 GPU error lines while collecting\n\
          [  900.000000] xe 0000:03:00.0: [drm] *ERROR* after\n\
          [  990.000000] xe 0000:03:00.0: [drm] *ERROR* reaction\n",
    );
    let (text, result) = timeline.finish(at(T0));
    assert_eq!(text.matches("*ERROR* after").count(), 1, "{text}");
    assert!(
        text.contains(
            " 2026-11-10T14:27:53.000Z     -10s  xe 0000:03:00.0: [drm] *ERROR* reaction  (kernel/kmsg-during.txt:3)"
        ),
        "{text}"
    );
    assert!(text.contains("# kernel/kmsg-during.txt has printk stamps only"), "{text}");
    assert_eq!(result, "5 events, 3 GPU errors; first 2026-11-10T14:13:03.000Z (-15m00s), last -10s");
}

/// A `kernel/kmsg.txt` cut at its event cap does not hide the events of the run's log that it does
/// not show.
#[cfg(target_os = "linux")]
#[test]
fn a_capped_log_hides_only_the_events_it_shows() {
    let wall = format_time(T0 - 1000 * MICROS);
    let mut log = String::new();
    for i in 0..=PER_ENTRY_MAX {
        let _ = writeln!(log, "[{i:5}.000000] {wall} xe 0000:03:00.0: [drm] *ERROR* fault {i}");
    }
    let last = PER_ENTRY_MAX;
    let mut timeline = Timeline::new(&[]);
    timeline.observe("kernel/kmsg.txt", log.as_bytes());
    // The last line of the log was past the cap; the run's log has it again, and the one before it.
    timeline.observe(
        "kernel/kmsg-during.txt",
        format!(
            "[{:5}.000000] {wall} xe 0000:03:00.0: [drm] *ERROR* fault {}\n\
             [{last:5}.000000] {wall} xe 0000:03:00.0: [drm] *ERROR* fault {last}\n",
            last - 1,
            last - 1
        )
        .as_bytes(),
    );
    let (text, result) = timeline.finish(at(T0));
    assert!(text.contains("fault 10000  (kernel/kmsg-during.txt:2)"), "{text}");
    assert_eq!(text.matches(&format!("fault {} ", last - 1)).count(), 1, "{text}");
    assert!(text.contains(&format!("# kernel/kmsg.txt: only its first {PER_ENTRY_MAX} events are used")));
    assert!(result.starts_with("10002 events, 10001 GPU errors"), "{result}");
}

/// A line repeated across the start of the run (the same text within a second) is one event, as
/// it would be inside one log.
#[cfg(target_os = "linux")]
#[test]
fn a_line_repeated_across_the_start_of_the_run_counts_once() {
    let mut timeline = Timeline::new(&[]);
    let error = "xe 0000:03:00.0: [drm] *ERROR* GT0: reset failed";
    let wall = |micros: i64| format_time(T0 - 100 * MICROS + micros);
    timeline.observe("kernel/kmsg.txt", format!("[  900.000000] {} {error}\n", wall(0)).as_bytes());
    timeline.observe(
        "kernel/kmsg-during.txt",
        format!("[  900.400000] {} {error}\n[  902.000000] {} {error}\n", wall(400_000), wall(2 * MICROS))
            .as_bytes(),
    );
    let (text, result) = timeline.finish(at(T0));
    assert_eq!(text.matches("reset failed").count(), 2, "{text}");
    assert!(!text.contains("(kernel/kmsg-during.txt:1)"), "{text}");
    assert!(text.contains("(kernel/kmsg-during.txt:2)"), "{text}");
    assert_eq!(result, "3 events, 2 GPU errors; first 2026-11-10T14:26:23.000Z (-1m40s), last -1m38s");
}
