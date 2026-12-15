// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/kmsg.rs`.

use super::*;
use crate::bundle::source::ReadResult;
use std::sync::Mutex;

/// A reader that only knows kern.log and records every path asked for.
struct FakeReader {
    kern_log: Option<&'static str>,
    asked: Mutex<Vec<String>>,
}

impl FakeReader {
    fn sync(kern_log: Option<&'static str>) -> Self {
        Self { kern_log, asked: Mutex::new(Vec::new()) }
    }
}

impl Reader for FakeReader {
    fn read(&self, path: &Path, _max: Bytes, keep: Keep) -> ReadResult {
        self.asked.lock().unwrap().push(format!("{} {keep:?}", path.display()));
        match (path == Path::new(KERN_LOG_PATH), self.kern_log) {
            (true, Some(text)) => ReadResult {
                outcome: ReadOutcome::Read,
                data: text.as_bytes().to_vec(),
                ..Default::default()
            },
            _ => ReadResult { outcome: ReadOutcome::Missing, ..Default::default() },
        }
    }
}

fn journal(outcome: ChildOutcome, output: &str) -> ChildResult {
    ChildResult { outcome, output: output.as_bytes().to_vec(), truncated: false, elapsed: Duration::ZERO }
}

fn ring(status: KmsgStatus, text: &str) -> impl Fn(Option<Duration>) -> KmsgRead {
    let text = text.to_owned();
    move |_| KmsgRead { status, text: text.clone() }
}

fn run(
    reader: &FakeReader,
    boot: Boot,
    since: Option<Duration>,
    journal: &ChildResult,
    kmsg: &dyn Fn(Option<Duration>) -> KmsgRead,
) -> Produced {
    let argv = journal_argv(since, boot == Boot::Previous);
    let mut out = kernel_log_with(
        reader,
        "kernel/kmsg.txt",
        boot,
        since,
        &argv,
        journal,
        Duration::from_secs(1000),
        kmsg,
    );
    assert_eq!(out.len(), 1);
    out.remove(0)
}

const MIN30: Option<Duration> = Some(Duration::from_secs(30 * 60));

/// One journal record as `journalctl -o json` prints it.
const RECORD: &str = "{\"__CURSOR\":\"s=1\",\"__REALTIME_TIMESTAMP\":\"1794320883250017\",\
\"__MONOTONIC_TIMESTAMP\":\"1000100\",\"_BOOT_ID\":\"b1\",\"_SOURCE_MONOTONIC_TIMESTAMP\":\"1000000\",\
\"MESSAGE\":\"hello\"}\n";
/// The record rendered.
const RENDERED: &str = "[    1.000000] 2026-11-10T14:28:03.250Z hello\n";

#[test]
fn a_journal_with_lines_is_the_log() {
    let reader = FakeReader::sync(None);
    let j = journal(ChildOutcome::Exited(0), RECORD);
    let out = run(&reader, Boot::Current, None, &j, &ring(KmsgStatus::Failed, ""));
    assert_eq!(out.status, Status::Collected);
    assert_eq!(String::from_utf8(out.data).unwrap(), RENDERED);
    assert_eq!(
        out.via,
        "journalctl -k -b 0 -n 200000 --no-pager -q -o json \
         --output-fields=MESSAGE,_SOURCE_MONOTONIC_TIMESTAMP,_BOOT_ID"
    );
    let mut capped = j.clone();
    capped.truncated = true;
    let out = run(&reader, Boot::Current, None, &capped, &ring(KmsgStatus::Failed, ""));
    assert_eq!(out.status, Status::Truncated);
    assert_eq!(out.reason, "larger than the size cap: first 192 MiB of journal output only");
}

#[test]
fn a_capped_or_unfinished_window_is_truncated_and_never_kern_log() {
    let reader = FakeReader::sync(Some("old kern.log contents\n"));
    // The output cap bounds a long window; the record it cut short is dropped.
    let lines = format!("{RECORD}{{\"__CURSOR\":\"s=2\",\"MESS");
    let mut capped = journal(ChildOutcome::Exited(0), &lines);
    capped.truncated = true;
    let out = run(&reader, Boot::Current, MIN30, &capped, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.status, Status::Truncated);
    assert_eq!(out.reason, "larger than the size cap: first 192 MiB of journal output only");
    assert_eq!(out.data, RENDERED.as_bytes());
    // A window that ran out of time keeps the lines it delivered.
    let slow = journal(ChildOutcome::TimedOut, RECORD);
    let out = run(&reader, Boot::Current, MIN30, &slow, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.status, Status::Truncated);
    assert_eq!(out.reason, "journalctl did not finish within 60 s; first lines only");
    assert_eq!(out.data, RENDERED.as_bytes());
    assert!(reader.asked.lock().unwrap().is_empty(), "kern.log must not be read");
    // Without a window, or with no output, a timeout still falls back.
    let out = run(&reader, Boot::Current, None, &slow, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.data, b"ring\n");
    let empty = journal(ChildOutcome::TimedOut, "");
    let out = run(&reader, Boot::Current, MIN30, &empty, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.data, b"ring\n");
}

#[test]
fn the_source_outlives_the_journal_run() {
    assert_eq!(journal_timeout(None), Duration::from_secs(20));
    assert_eq!(journal_timeout(MIN30), Duration::from_secs(60));
    assert!(source_timeout(MIN30) >= journal_timeout(MIN30) + Duration::from_secs(30));
    assert!(source_timeout(None) >= journal_timeout(None) + Duration::from_secs(30));
}

#[test]
fn an_empty_window_is_a_result_and_never_kern_log() {
    let reader = FakeReader::sync(Some("old kern.log contents\n"));
    for output in ["", "-- No entries --\n"] {
        let j = journal(ChildOutcome::Exited(0), output);
        let out = run(&reader, Boot::Current, MIN30, &j, &ring(KmsgStatus::Read, "ring text\n"));
        assert_eq!(out.status, Status::Collected);
        assert_eq!(String::from_utf8_lossy(&out.data), "no kernel messages in the last 30 minutes\n");
        assert!(out.via.contains("_TRANSPORT=kernel"));
    }
    assert!(reader.asked.lock().unwrap().is_empty(), "kern.log must not be read");
    let j = journal(ChildOutcome::Exited(0), "");
    let day = Some(Duration::from_secs(86_400));
    let out = run(&reader, Boot::Current, day, &j, &ring(KmsgStatus::Read, ""));
    assert_eq!(String::from_utf8_lossy(&out.data), "no kernel messages in the last 1 day\n");
    let five = Some(Duration::from_secs(300));
    let out = run(&reader, Boot::Current, five, &j, &ring(KmsgStatus::Read, ""));
    assert_eq!(String::from_utf8_lossy(&out.data), "no kernel messages in the last 5 minutes\n");
}

#[test]
fn without_a_window_an_empty_journal_falls_back_to_the_ring() {
    let reader = FakeReader::sync(None);
    let j = journal(ChildOutcome::Exited(0), "");
    let out = run(&reader, Boot::Current, None, &j, &ring(KmsgStatus::Read, "[    1.000000] ring\n"));
    assert_eq!(out.data, b"[    1.000000] ring\n");
    assert_eq!(out.via, KMSG_PATH);
}

#[test]
fn the_ring_is_filtered_by_a_cutoff_on_the_monotonic_clock() {
    // The cutoff is the monotonic reading minus the window.
    let reader = FakeReader::sync(None);
    let j = journal(ChildOutcome::Exited(1), "boom");
    let seen = std::cell::Cell::new(None);
    let argv = journal_argv(MIN30, false);
    let kmsg = |nb: Option<Duration>| {
        seen.set(Some(nb));
        KmsgRead { status: KmsgStatus::Read, text: "x\n".into() }
    };
    let out =
        kernel_log_with(&reader, "k", Boot::Current, MIN30, &argv, &j, Duration::from_secs(5000), &kmsg);
    assert_eq!(out[0].status, Status::Collected);
    assert_eq!(seen.get(), Some(Some(Duration::from_secs(5000 - 1800))));
    // Shorter uptime than the window: the cutoff saturates at zero. No window: no cutoff.
    kernel_log_with(&reader, "k", Boot::Current, MIN30, &argv, &j, Duration::from_secs(60), &kmsg);
    assert_eq!(seen.get(), Some(Some(Duration::ZERO)));
    kernel_log_with(
        &reader,
        "k",
        Boot::Current,
        None,
        &journal_argv(None, false),
        &j,
        Duration::from_secs(60),
        &kmsg,
    );
    assert_eq!(seen.get(), Some(None));
    // An unreadable clock (zero) applies no cutoff instead of dropping everything.
    kernel_log_with(&reader, "k", Boot::Current, MIN30, &argv, &j, Duration::ZERO, &kmsg);
    assert_eq!(seen.get(), Some(None));
}

#[test]
fn records_before_the_cutoff_are_dropped() {
    let mut text = String::new();
    let cutoff = Some(Duration::from_secs(10));
    append_record(&mut text, b"6,1,5000000,-;too early\n", cutoff);
    append_record(&mut text, b"6,2,10000000,-;on the line\n", cutoff);
    append_record(&mut text, b"6,3,12500000,-;later\n SUBSYSTEM=x\n", cutoff);
    append_record(&mut text, b"garbage", cutoff);
    append_record(&mut text, b"6,4,1,-;kept without cutoff\n", None);
    assert_eq!(
        text,
        "[   10.000000] on the line\n[   12.500000] later\n[    0.000001] kept without cutoff\n"
    );
}

#[test]
fn concatenated_ring_reads_are_split_into_records() {
    let data = b"6,1,5000000,-;too early\n SUBSYSTEM=x\n6,2,12000000,-;kept\n DEVICE=y\n\n6,3,13000000,-;also kept\n";
    let mut text = String::new();
    append_records(&mut text, data, Some(Duration::from_secs(10)));
    assert_eq!(text, "[   12.000000] kept\n[   13.000000] also kept\n");
    let mut all = String::new();
    append_records(&mut all, data, None);
    assert_eq!(all.lines().count(), 3);
}

#[test]
fn the_previous_boot_has_only_the_journal() {
    let reader = FakeReader::sync(Some("kern.log\n"));
    let gone = journal(
        ChildOutcome::Exited(1),
        "Data from the specified boot (-1) is not available: No such boot ID\n",
    );
    let out = run(&reader, Boot::Previous, None, &gone, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!((out.status, out.reason.as_str()), (Status::Skipped, "no persistent journal"));
    // systemd 255 spelling of a boot that is not in the journal.
    let newer = journal(
        ChildOutcome::Exited(1),
        "No journal boot entry found from the specified boot offset (-1).\n",
    );
    let out = run(&reader, Boot::Previous, None, &newer, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!((out.status, out.reason.as_str()), (Status::Skipped, "no persistent journal"));
    let denied = journal(
        ChildOutcome::Exited(0),
        "Hint: You are currently not seeing messages from other users and the system.\n",
    );
    let out = run(&reader, Boot::Previous, None, &denied, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.status, Status::Skipped);
    assert!(out.reason.starts_with("needs root, CAP_SYSLOG"), "{}", out.reason);
    let missing = journal(ChildOutcome::NotFound, "");
    let out = run(&reader, Boot::Previous, None, &missing, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.reason, "journalctl not installed");
    let slow = journal(ChildOutcome::TimedOut, "");
    let out = run(&reader, Boot::Previous, None, &slow, &ring(KmsgStatus::Read, "ring\n"));
    assert_eq!(out.reason, "journalctl did not finish within 20 s");
    let failed = journal(ChildOutcome::SpawnFailed("x".into()), "");
    assert_eq!(
        run(&reader, Boot::Previous, None, &failed, &ring(KmsgStatus::Read, "")).reason,
        "journalctl could not be started"
    );
    assert!(reader.asked.lock().unwrap().is_empty());
}

#[test]
fn kern_log_is_the_last_resort_for_the_current_boot() {
    let reader = FakeReader::sync(Some("Nov 10 host kernel: line\n"));
    let j = journal(ChildOutcome::NotFound, "");
    let out = run(&reader, Boot::Current, None, &j, &ring(KmsgStatus::Denied, ""));
    assert_eq!(out.data, b"Nov 10 host kernel: line\n");
    assert_eq!(out.via, "/var/log/kern.log (may include earlier boots)");
    assert_eq!(reader.asked.lock().unwrap().as_slice(), ["/var/log/kern.log Tail"]);
    let out = run(&reader, Boot::Current, MIN30, &j, &ring(KmsgStatus::Failed, ""));
    assert_eq!(out.via, "/var/log/kern.log (may include earlier boots; --since not applied)");
    // Nothing readable at all: the gate is the kernel log.
    let none = FakeReader::sync(None);
    let out = run(&none, Boot::Current, None, &j, &ring(KmsgStatus::Denied, ""));
    assert_eq!(out.status, Status::Skipped);
    assert!(out.reason.starts_with("needs root, CAP_SYSLOG"));
}

#[test]
fn journal_failures_are_explained() {
    let t = Duration::from_secs(20);
    assert_eq!(journal_skip_reason(&ChildOutcome::NotFound, t), "journalctl not installed");
    assert_eq!(journal_skip_reason(&ChildOutcome::TimedOut, t), "journalctl did not finish within 20 s");
    assert_eq!(
        journal_skip_reason(&ChildOutcome::SpawnFailed("e".into()), t),
        "journalctl could not be started"
    );
    assert!(journal_skip_reason(&ChildOutcome::Exited(1), t).is_empty());
}

#[test]
fn a_missing_ring_device_is_failed_not_a_panic() {
    let read = read_kmsg(Path::new("/nonexistent/kmsg"), None);
    assert_eq!(read.status, KmsgStatus::Failed);
    assert!(read.text.is_empty());
}

fn log_artifact(status: Status, data: &str) -> Produced {
    Produced {
        rel_path: "kernel/kmsg.txt".to_owned(),
        status,
        data: data.as_bytes().to_vec(),
        ..Default::default()
    }
}

#[test]
fn the_extract_sits_next_to_its_log() {
    assert_eq!(extract_path("kernel/kmsg.txt"), "kernel/kmsg-extract.txt");
    assert_eq!(extract_path("kernel/kmsg-prev-boot.txt"), "kernel/kmsg-prev-boot-extract.txt");
    let log = [log_artifact(Status::Collected, "[1.0] xe: *ERROR* boom\n")];
    let extract = extract_artifact(&log, "kernel/kmsg.txt", &Scope::default()).unwrap();
    assert_eq!(extract.rel_path, "kernel/kmsg-extract.txt");
    assert_eq!(extract.status, Status::Collected);
    assert_eq!(extract.via, "derived from kernel/kmsg.txt");
    assert!(String::from_utf8_lossy(&extract.data).contains("*ERROR* boom"));
    let cut = [log_artifact(Status::Truncated, "[1.0] xe: *ERROR* boom\n")];
    let text =
        String::from_utf8_lossy(&extract_artifact(&cut, "kernel/kmsg.txt", &Scope::default()).unwrap().data)
            .into_owned();
    assert!(text.contains("cut at its size limit"));
}

#[test]
fn no_extract_without_a_log_to_derive_it_from() {
    for log in [
        log_artifact(Status::Skipped, ""),
        log_artifact(Status::Collected, ""),
        log_artifact(Status::Collected, "no kernel messages in the last 30 minutes\n"),
    ] {
        assert!(extract_artifact(&[log], "kernel/kmsg.txt", &Scope::default()).is_none());
    }
    assert!(extract_artifact(&[], "kernel/kmsg.txt", &Scope::default()).is_none());
}

/// The ring was at 1000.000000 and the wall clock at 14:28:03.5 when the run started.
const STARTED: Option<(Option<Duration>, Duration)> =
    Some((Some(Duration::from_secs(1000)), Duration::from_micros(1_794_320_883_500_000)));
const ERROR_LINE: &str = "[ 1001.250000] xe 0000:03:00.0: [drm] *ERROR* GT0: reset failed";

fn during(
    started: Option<(Option<Duration>, Duration)>,
    kmsg: &dyn Fn(Option<Duration>) -> KmsgRead,
    journal: &dyn Fn(&[String]) -> ChildResult,
) -> Produced {
    let mut out = kernel_log_during_with("kernel/kmsg-during.txt", started, &Scope::default(), kmsg, journal);
    assert_eq!(out.len(), 1);
    out.remove(0)
}

fn no_journal(_: &[String]) -> ChildResult {
    panic!("the journal is only for a denied ring");
}

#[test]
fn the_run_counts_the_gpu_error_lines_it_provoked() {
    let log = format!("{ERROR_LINE}\n[ 1002.000000] usb 1-1: new device\n[ 1003.000000] audit: type=1400\n");
    let out = during(STARTED, &ring(KmsgStatus::Read, &log), &no_journal);
    assert_eq!(out.status, Status::Collected);
    assert_eq!(out.via, KMSG_PATH);
    let text = String::from_utf8_lossy(&out.data).into_owned();
    assert!(text.starts_with("result: 1 GPU error lines while collecting\n# "), "{text}");
    assert!(text.ends_with(&log), "{text}");
}

#[test]
fn the_ring_is_read_from_the_start_on() {
    let seen = Mutex::new(None);
    let kmsg = |not_before: Option<Duration>| {
        *seen.lock().unwrap() = Some(not_before);
        KmsgRead { status: KmsgStatus::Read, text: String::new() }
    };
    let out = during(STARTED, &kmsg, &no_journal);
    // Strictly after the newest record the ring held: the record stamped at the start is not new.
    assert_eq!(*seen.lock().unwrap(), Some(Some(Duration::from_micros(1_000_000_001))));
    let text = String::from_utf8_lossy(&out.data).into_owned();
    assert_eq!(text.lines().next(), Some("result: 0 GPU error lines while collecting"));
}

#[test]
fn a_denied_ring_falls_back_to_the_journal_of_the_run() {
    let asked = Mutex::new(Vec::new());
    let records = "{\"__REALTIME_TIMESTAMP\":\"1794320883499999\",\"_BOOT_ID\":\"b1\",\
\"_SOURCE_MONOTONIC_TIMESTAMP\":\"999000000\",\"MESSAGE\":\"before the start\"}\n\
{\"__REALTIME_TIMESTAMP\":\"1794320884250017\",\"_BOOT_ID\":\"b1\",\
\"_SOURCE_MONOTONIC_TIMESTAMP\":\"1001250000\",\"MESSAGE\":\"xe 0000:03:00.0: [drm] *ERROR* GT0: reset failed\"}\n";
    let run = |argv: &[String]| {
        *asked.lock().unwrap() = argv.to_vec();
        journal(ChildOutcome::Exited(0), records)
    };
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &run);
    // The query is the whole second; the records are cut at the microsecond.
    assert_eq!(asked.lock().unwrap()[4], "--since=@1794320883");
    assert!(out.via.starts_with("journalctl -k -b 0 --since=@1794320883"), "{}", out.via);
    let text = String::from_utf8_lossy(&out.data).into_owned();
    assert!(text.starts_with("result: 1 GPU error lines while collecting\n"), "{text}");
    assert!(
        text.ends_with(
            "[ 1001.250000] 2026-11-10T14:28:04.250Z xe 0000:03:00.0: [drm] *ERROR* GT0: reset failed\n"
        ),
        "{text}"
    );
    assert!(!text.contains("before the start"), "{text}");
}

#[test]
fn a_quiet_journal_is_a_result_and_an_unreadable_log_is_skipped() {
    let quiet = |_: &[String]| journal(ChildOutcome::Exited(0), "-- No entries --\n");
    let out = during(STARTED, &ring(KmsgStatus::Failed, ""), &quiet);
    assert_eq!(out.status, Status::Collected);
    let text = String::from_utf8_lossy(&out.data).into_owned();
    assert_eq!(text.lines().next(), Some("result: 0 GPU error lines while collecting"));

    let hint = |_: &[String]| {
        journal(ChildOutcome::Exited(0), "Hint: You are currently not seeing messages from other users.\n")
    };
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &hint);
    assert_eq!((out.status, out.reason), (Status::Skipped, needs_text(Gate::KernelLog)));

    let missing = |_: &[String]| journal(ChildOutcome::NotFound, "");
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &missing);
    assert_eq!((out.status, out.reason.as_str()), (Status::Skipped, "journalctl not installed"));
}

#[test]
fn without_a_recorded_start_the_run_log_is_skipped() {
    let out = during(None, &ring(KmsgStatus::Read, ERROR_LINE), &no_journal);
    assert_eq!(out.status, Status::Skipped);
    assert_eq!(out.reason, "the start of the collection was not recorded");
}

#[test]
fn a_record_at_the_start_is_kept_and_one_a_microsecond_earlier_is_not() {
    let start = Duration::from_secs(1000);
    let mut ring = String::new();
    append_records(&mut ring, b"6,1,999999999,-;early\n6,2,1000000000,-;at the start\n", Some(start));
    assert_eq!(ring, "[ 1000.000000] at the start\n");
    let json = |us: u64, message: &str| {
        format!(
            "{{\"__REALTIME_TIMESTAMP\":\"{us}\",\"_SOURCE_MONOTONIC_TIMESTAMP\":\"5\",\"MESSAGE\":\"{message}\"}}\n"
        )
    };
    let output = format!(
        "-- note --\n{}{}{}{{\"MESSAGE\":\"no wall clock\"}}\n",
        json(1_999_999, "early"),
        json(2_000_000, "at the start"),
        json(2_000_001, "later")
    );
    let kept = String::from_utf8(since_realtime(output.as_bytes(), Duration::from_secs(2))).unwrap();
    assert_eq!(kept, format!("{}{}", json(2_000_000, "at the start"), json(2_000_001, "later")));
}

#[test]
fn the_start_is_the_newest_stamp_of_the_ring_not_a_reading_of_another_clock() {
    let dir = tempfile::tempdir().unwrap();
    let ring = dir.path().join("kmsg");
    std::fs::write(&ring, "6,1,500,-;one\n SUBSYSTEM=x\n6,2,177279034000,-;newest\n SUBSYSTEM=y\n").unwrap();
    assert_eq!(newest_stamp(&ring), Some(Duration::from_micros(177_279_034_000)));
    std::fs::write(&ring, "").unwrap();
    assert_eq!(newest_stamp(&ring), Some(Duration::ZERO));
    assert_eq!(newest_stamp(&dir.path().join("missing")), None);
}

#[test]
fn a_ring_that_was_unreadable_at_the_start_is_not_used() {
    let asked = Mutex::new(false);
    let kmsg = |_: Option<Duration>| {
        *asked.lock().unwrap() = true;
        KmsgRead { status: KmsgStatus::Read, text: ERROR_LINE.to_owned() }
    };
    let records = "{\"__REALTIME_TIMESTAMP\":\"1794320884250017\",\"_BOOT_ID\":\"b1\",\
\"_SOURCE_MONOTONIC_TIMESTAMP\":\"1001250000\",\"MESSAGE\":\"from the journal\"}\n";
    let run = |_: &[String]| journal(ChildOutcome::Exited(0), records);
    let started = Some((None, Duration::from_secs(1_794_320_883)));
    let out = during(started, &kmsg, &run);
    assert!(!*asked.lock().unwrap());
    assert!(out.via.starts_with("journalctl"), "{}", out.via);
    assert!(String::from_utf8_lossy(&out.data).ends_with("from the journal\n"));
}

#[test]
fn a_journal_reply_with_a_note_among_the_records_keeps_the_records() {
    let records = "{\"__REALTIME_TIMESTAMP\":\"1794320884250017\",\"_BOOT_ID\":\"b1\",\
\"_SOURCE_MONOTONIC_TIMESTAMP\":\"1001250000\",\"MESSAGE\":\"xe 0000:03:00.0: [drm] *ERROR* reset\"}\n";
    let reply = format!("-- Journal begins at Mon --\n{records}-- note --\n");
    let run = |_: &[String]| journal(ChildOutcome::Exited(0), &reply);
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &run);
    let text = String::from_utf8_lossy(&out.data).into_owned();
    assert_eq!(out.status, Status::Collected);
    assert!(text.starts_with("result: 1 GPU error lines while collecting\n"), "{text}");
    assert_eq!(text.lines().count(), 3, "{text}");
    assert!(!text.contains("Journal begins") && !text.contains("-- note --"), "{text}");
}

#[test]
fn a_journal_without_a_persistent_log_or_past_its_time_is_skipped() {
    let none = |_: &[String]| journal(ChildOutcome::Exited(1), "No journal files were found.\n");
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &none);
    assert_eq!((out.status, out.reason), (Status::Skipped, needs_text(Gate::KernelLog)));
    let slow = |_: &[String]| journal(ChildOutcome::TimedOut, "");
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &slow);
    assert_eq!(out.status, Status::Skipped);
    assert_eq!(out.reason, "journalctl did not finish within 20 s");
}

#[test]
fn a_journal_cut_at_the_size_cap_is_truncated() {
    let mut cut = journal(ChildOutcome::Exited(0), "-- No entries --\n");
    cut.truncated = true;
    let run = |_: &[String]| cut.clone();
    let out = during(STARTED, &ring(KmsgStatus::Denied, ""), &run);
    assert_eq!(out.status, Status::Truncated);
    assert!(out.reason.starts_with("larger than the size cap"), "{}", out.reason);
}
