// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/devcd_index.rs`.

use super::*;

const BDF: PciAddress = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };

fn clocks(realtime: u64, monotonic: u64, boottime: u64) -> Clocks {
    Clocks {
        realtime: Duration::from_secs(realtime),
        monotonic: Duration::from_secs(monotonic),
        boottime: Duration::from_secs(boottime),
        utc_offset_secs: 0,
    }
}

fn present(name: &str, snapshot: Option<u64>) -> Present {
    Present {
        name: name.to_owned(),
        size: Some(2048),
        truncated: false,
        snapshot: snapshot.map(Duration::from_secs),
    }
}

#[test]
fn created_lines_are_taken_per_device_in_order() {
    let log = "\
[    5.000001] xe 0000:03:00.0: [drm] GT0: something else
[  100.250000] xe 0000:03:00.0: [drm] Xe device coredump has been created
[  101.000000] xe 0000:84:00.0: [drm] Xe device coredump has been created
[  900.000500] xe 0000:03:00.0: [drm] Xe device coredump has been created
[  901.000000] xe 0000:03:00.0: [drm] Check your /sys/class/drm/card0/device/devcoredump/data
";
    assert_eq!(created_stamps(log, &BDF), [Duration::new(100, 250_000_000), Duration::new(900, 500_000)]);
    assert_eq!(created_stamps("", &BDF), Vec::<Duration>::new());
    assert!(
        created_stamps("[ x] xe 0000:03:00.0: [drm] Xe device coredump has been created", &BDF).is_empty()
    );
}

#[test]
fn the_snapshot_time_comes_from_the_header() {
    let head = b"**** Xe Device Coredump ****\nReason: job timed out\nSnapshot time: 1781000000.250000000\nUptime: 5.0\n";
    assert_eq!(snapshot_time(head), Some(Duration::new(1_781_000_000, 250_000_000)));
    assert_eq!(snapshot_time(b"Snapshot time: 12.5\n"), Some(Duration::new(12, 500_000_000)));
    assert_eq!(snapshot_time(b"no header here"), None);
    assert_eq!(snapshot_time(b"Snapshot time: soon\n"), None);
    let mut far = vec![b'x'; HEADER_BYTES];
    far.extend_from_slice(b"\nSnapshot time: 1.0\n");
    assert_eq!(snapshot_time(&far), None, "only the head is searched");
}

#[test]
fn ages_are_written_in_words() {
    assert_eq!(describe_age(Duration::from_secs(40)), "40 s");
    assert_eq!(describe_age(Duration::from_secs(725)), "12 min");
    assert_eq!(describe_age(Duration::from_mins(185)), "3 h 5 min");
    assert_eq!(describe_age(Duration::from_hours(52)), "2 d 4 h");
}

#[test]
fn a_present_dump_is_matched_to_the_newest_created_line() {
    // Booted at realtime 9000; the lines were logged 400 s and 900 s after boot.
    let c = clocks(10_000, 1000, 1000);
    let created = [Duration::from_secs(400), Duration::from_secs(900)];
    let text = index_text(&[present("devcd7", None)], Some(&created), &c, false);
    assert_eq!(
        text,
        "result: 1 device coredumps present, 1 created this boot and no longer present\n\
         devcd7: 2.0 KiB, created 1970-01-01T02:45:00Z (1 min ago) per the kernel log\n\
         created 1970-01-01T02:36:40Z (10 min ago), not present (expired, released, or not kept)\n"
    );
}

#[test]
fn the_dump_header_wins_over_the_log() {
    let c = clocks(10_000, 1000, 1000);
    let created = [Duration::from_secs(900)];
    let text = index_text(&[present("devcd1", Some(9_700))], Some(&created), &c, false);
    assert!(text.starts_with("result: 1 device coredumps present, 0 created this boot"), "{text}");
    assert!(text.contains("devcd1: 2.0 KiB, created 1970-01-01T02:41:40Z (5 min ago) per the dump header"));
}

#[test]
fn a_dump_without_a_log_line_has_no_creation_time() {
    let c = clocks(10_000, 1000, 1000);
    let text = index_text(&[present("devcd2", None)], Some(&[]), &c, false);
    assert_eq!(
        text,
        "result: 1 device coredumps present, 0 created this boot and no longer present\n\
         devcd2: 2.0 KiB, no matching kernel log line, creation time unknown\n"
    );
}

#[test]
fn created_lines_without_a_dump_are_counted_as_gone() {
    let c = clocks(10_000, 1000, 1000);
    let created = [Duration::from_secs(100), Duration::from_secs(200)];
    let text = index_text(&[], Some(&created), &c, false);
    assert!(
        text.starts_with("result: 0 device coredumps present, 2 created this boot and no longer present\n")
    );
    assert_eq!(text.matches("not present (expired, released, or not kept)").count(), 2);
}

#[test]
fn an_unreadable_kernel_log_is_said_so_and_the_dumps_are_still_listed() {
    let c = clocks(10_000, 1000, 1000);
    let mut dump = present("devcd4", Some(9_000));
    dump.size = None;
    let text = index_text(&[dump], None, &c, false);
    assert!(text.starts_with("result: 1 device coredumps present, kernel log not readable"), "{text}");
    assert!(text.contains("devcd4: unreadable, created "), "{text}");
}

#[test]
fn a_suspend_is_noted_and_a_capped_dump_is_marked() {
    let c = clocks(10_000, 1000, 1600);
    let mut dump = present("devcd1", None);
    dump.truncated = true;
    dump.size = Some(32 * 1024 * 1024);
    let text = index_text(&[dump], Some(&[Duration::from_secs(900)]), &c, false);
    assert!(text.contains("devcd1: at least 32.0 MiB,"), "{text}");
    assert!(text.contains("the 600 s the host was suspended"), "{text}");
}

#[test]
fn a_stamp_from_before_the_clocks_cannot_be_placed() {
    let c = clocks(10, 5, 5);
    let text = index_text(&[], Some(&[Duration::from_secs(50)]), &c, false);
    assert!(
        text.contains("created at an unknown time, not present (expired, released, or not kept)"),
        "{text}"
    );
}

#[test]
fn a_dump_without_a_header_says_why_its_time_is_unknown() {
    let c = clocks(10_000, 1000, 1000);
    let text = index_text(&[present("devcd4", None)], None, &c, false);
    assert!(text.contains("devcd4: 2.0 KiB, creation time unknown (kernel log not readable)\n"), "{text}");
}

#[test]
fn a_few_microseconds_between_the_clocks_is_no_suspend() {
    let mut c = clocks(10_000, 1000, 1000);
    c.boottime += Duration::from_nanos(200);
    let text = index_text(&[present("devcd1", None)], Some(&[Duration::from_secs(900)]), &c, false);
    assert!(!text.contains("note:"), "{text}");
}

#[test]
fn a_suspend_is_not_noted_when_no_time_came_from_the_log() {
    let c = clocks(10_000, 1000, 1600);
    let text = index_text(&[present("devcd1", Some(9_000))], Some(&[]), &c, false);
    assert!(!text.contains("note:"), "{text}");
}

#[test]
fn a_disabled_devcoredump_is_noted() {
    let c = clocks(10_000, 1000, 1000);
    let created = [Duration::from_secs(900)];
    let text = index_text(&[], Some(&created), &c, true);
    assert!(
        text.ends_with(
            "note: devcoredump is disabled (/sys/class/devcoredump/disabled), so the kernel keeps no dumps\n"
        ),
        "{text}"
    );
}

#[test]
fn the_newest_lines_go_to_the_present_dumps() {
    let c = clocks(10_000, 1000, 1000);
    let lines = [Duration::from_secs(100), Duration::from_secs(500), Duration::from_secs(900)];
    let text = index_text(&[present("devcd8", None), present("devcd9", None)], Some(&lines), &c, false);
    assert!(text.starts_with("result: 2 device coredumps present, 1 created this boot"), "{text}");
    assert!(text.contains("devcd8: 2.0 KiB, created 1970-01-01T02:38:20Z"), "{text}");
    assert!(text.contains("devcd9: 2.0 KiB, created 1970-01-01T02:45:00Z"), "{text}");
    assert!(text.contains("created 1970-01-01T02:31:40Z (15 min ago), not present"), "{text}");
}

#[test]
fn more_dumps_than_lines_leave_the_oldest_dumps_without_a_time() {
    let c = clocks(10_000, 1000, 1000);
    let lines = [Duration::from_secs(900)];
    let text = index_text(&[present("devcd8", None), present("devcd9", None)], Some(&lines), &c, false);
    assert!(text.contains("devcd8: 2.0 KiB, no matching kernel log line"), "{text}");
    assert!(text.contains("devcd9: 2.0 KiB, created 1970-01-01T02:45:00Z"), "{text}");
    assert!(text.starts_with("result: 2 device coredumps present, 0 created"), "{text}");
}

#[test]
fn a_longer_address_is_not_this_device() {
    let log = "\
[  100.000000] xe 10000:03:00.0: [drm] Xe device coredump has been created
[  101.000000] xe 0000:03:00.0: [drm] Xe device coredump has been created
";
    assert_eq!(created_stamps(log, &BDF), [Duration::from_secs(101)]);
}

#[test]
fn a_stamp_needs_exactly_six_digits() {
    let log = "\
[  100.5] xe 0000:03:00.0: [drm] Xe device coredump has been created
[  101.1234567] xe 0000:03:00.0: [drm] Xe device coredump has been created
";
    assert_eq!(created_stamps(log, &BDF), Vec::<Duration>::new());
}
