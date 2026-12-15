// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/gate.rs`.
//!
//! The kernel lines are the ones `gpu_state_tests.rs` checks against Linux v7.4-rc7. The ring
//! buffer fixtures use the `/dev/kmsg` record format (`pri,seq,usec,flags;message`) of
//! Documentation/ABI/testing/dev-kmsg.

use std::cell::Cell;
use std::os::unix::fs::symlink;

use super::*;
use crate::bundle::source::{Profile, SourceOptions, Status};
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put, text_of};

const GPU: &str = "0000:03:00.0";
const OTHER: &str = "0000:84:00.0";
const GT_FAILS: &str = "xe 0000:03:00.0: [drm] *ERROR* Tile0: GT0: Force wake domain 0: wake. MMIO unreliable (forcewake register returns 0xFFFFFFFF)!";
const GT_RESET: &str = "xe 0000:03:00.0: [drm] SIGID=7 Tile0: GT0: GT: reset done";
const REINIT: &str = "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0";
const WEDGED: &str = "xe 0000:03:00.0: [drm] *ERROR* SIGID=3 FATAL (-EIO) WEDGED: Device declared wedged!";
const ALL_ONES: [u8; 4] = [0xff; 4];
const INTEL_IDS: [u8; 4] = [0x86, 0x80, 0x4f, 0x56];

fn device(bdf: &str) -> GpuDevice {
    GpuDevice {
        bdf: PciAddress::parse(bdf).unwrap(),
        os_path: format!("/sys/devices/pci0000:00/0000:00:01.0/{bdf}"),
    }
}

/// A fixture host: sysfs devices, a ring buffer file and the `panic_on_warn` sysctl.
struct Host {
    dir: PrivateTempDir,
}

impl Host {
    fn new() -> Self {
        Self { dir: PrivateTempDir::create("gate").unwrap() }
    }

    fn paths(&self) -> Paths {
        let root = self.dir.path();
        Paths {
            pci_devices: root.join("devices"),
            kmsg: root.join("kmsg"),
            panic_on_warn: root.join("panic_on_warn"),
        }
    }

    /// A GPU with a power state and a config space head, bound to `driver`.
    fn gpu(&self, bdf: &str, driver: Option<&str>, power: &str, config: [u8; 4]) {
        let root = self.dir.path();
        put(root, &format!("devices/{bdf}/power/runtime_status"), format!("{power}\n"));
        put(root, &format!("devices/{bdf}/config"), config);
        if let Some(driver) = driver {
            symlink(format!("../../../bus/pci/drivers/{driver}"), root.join(format!("devices/{bdf}/driver")))
                .unwrap();
        }
    }

    /// The ring buffer: one record per `(microseconds, message)`.
    fn ring(&self, records: &[(u64, &str)]) {
        let text: String = records
            .iter()
            .enumerate()
            .map(|(seq, (usec, line))| format!("6,{seq},{usec},-;{line}\n"))
            .collect();
        put(self.dir.path(), "kmsg", text);
    }

    fn panic_on_warn(&self, value: &str) {
        put(self.dir.path(), "panic_on_warn", value);
    }
}

fn no_journal() -> ChildResult {
    ChildResult {
        outcome: ChildOutcome::NotFound,
        output: Vec::new(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

/// What the journal run prints for `lines` (oldest first): newest line first.
fn journal_with(lines: &[&str]) -> ChildResult {
    let newest_first: Vec<&str> = lines.iter().rev().copied().collect();
    ChildResult {
        outcome: ChildOutcome::Exited(0),
        output: format!("{}\n", newest_first.join("\n")).into_bytes(),
        truncated: false,
        elapsed: Duration::ZERO,
    }
}

/// A reader that never answers for the paths that contain one of `hung`.
struct HangingReader {
    inner: FsReader,
    hung: Vec<String>,
}

impl Reader for HangingReader {
    fn read(&self, path: &Path, max: Bytes, keep: Keep) -> ReadResult {
        if self.hung.iter().any(|part| path.to_string_lossy().contains(part.as_str())) {
            return ReadResult {
                outcome: ReadOutcome::Failed,
                error: NO_ANSWER.to_owned(),
                ..ReadResult::default()
            };
        }
        self.inner.read(path, max, keep)
    }
}

fn detect_hung(host: &Host, gpus: &[GpuDevice], hung: &[&str]) -> LinuxGate {
    let reader = Arc::new(HangingReader {
        inner: FsReader::default(),
        hung: hung.iter().map(|part| (*part).to_owned()).collect(),
    });
    LinuxGate::detect_with(gpus, None, &host.paths(), reader, &no_journal)
}

fn detect(host: &Host, gpus: &[GpuDevice], journal: &dyn Fn() -> ChildResult) -> (LinuxGate, Arc<FsReader>) {
    detect_for(host, gpus, None, journal)
}

fn detect_for(
    host: &Host,
    gpus: &[GpuDevice],
    targets: Option<Vec<PciAddress>>,
    journal: &dyn Fn() -> ChildResult,
) -> (LinuxGate, Arc<FsReader>) {
    let reader = Arc::new(FsReader::default());
    let gate = LinuxGate::detect_with(gpus, targets, &host.paths(), reader.clone(), journal);
    (gate, reader)
}

fn state_of(gate: &LinuxGate, bdf: &str) -> DeviceState {
    gate.states().into_iter().find(|state| state.bdf == PciAddress::parse(bdf).unwrap()).unwrap()
}

#[test]
fn the_driver_binding_sets_the_starting_state() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.gpu(OTHER, Some("vfio-pci"), "suspended", INTEL_IDS);
    host.gpu("0000:85:00.0", None, "suspended", INTEL_IDS);
    let gpus = [device(GPU), device(OTHER), device("0000:85:00.0")];
    let (gate, _) = detect(&host, &gpus, &no_journal);
    let xe = state_of(&gate, GPU);
    assert_eq!((xe.driver.as_deref(), xe.state), (Some("xe"), GpuState::Ok));
    assert_eq!(state_of(&gate, OTHER).state, GpuState::OtherDriver);
    // A GPU without a driver is only NoDriver once the log says its probe failed.
    let unbound = state_of(&gate, "0000:85:00.0");
    assert_eq!((unbound.driver, unbound.state), (None, GpuState::Ok));
}

#[test]
fn the_ring_buffer_is_replayed_for_every_gpu() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.gpu(OTHER, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, "unrelated"), (2_000_000, GT_FAILS)]);
    let (gate, _) = detect(&host, &[device(GPU), device(OTHER)], &|| panic!("the journal is not needed"));
    let failed = state_of(&gate, GPU);
    assert_eq!(failed.state, GpuState::Failed);
    assert_eq!(failed.evidence.len(), 1);
    assert!(failed.evidence[0].contains("MMIO unreliable"));
    assert_eq!(state_of(&gate, OTHER).state, GpuState::Ok);
    let reason = gate.verdict(Touch::Driver(failed.bdf)).unwrap();
    assert!(reason.contains("GPU 0000:03:00.0 is failed"), "{reason}");
    // Every GPU is tracked, not only the ones the run selected: the other one blocks all-GPU tools.
    assert!(gate.verdict(Touch::AllGpus).unwrap().contains("0000:03:00.0"));
    assert_eq!(gate.verdict(Touch::Driver(state_of(&gate, OTHER).bdf)), None);
}

#[test]
fn a_ring_buffer_that_cannot_be_read_falls_back_to_the_journal() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    let calls = Cell::new(0);
    let journal = || {
        calls.set(calls.get() + 1);
        journal_with(&["unrelated", GT_FAILS])
    };
    let (gate, _) = detect(&host, &[device(GPU)], &journal);
    assert_eq!(calls.get(), 1);
    let state = state_of(&gate, GPU);
    assert_eq!(state.state, GpuState::Failed);
    assert!(state.evidence.iter().all(|line| !line.contains("not readable")));
}

#[test]
fn without_any_kernel_log_the_evidence_says_so() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", ALL_ONES);
    host.gpu(OTHER, Some("xe"), "suspended", INTEL_IDS);
    let failing = || ChildResult { outcome: ChildOutcome::Exited(1), ..no_journal() };
    let (gate, _) = detect(&host, &[device(GPU), device(OTHER)], &failing);
    let ok = state_of(&gate, OTHER);
    assert_eq!(ok.state, GpuState::Ok);
    assert_eq!(ok.evidence, [LOG_UNREADABLE]);
    // The config space still tells.
    let dead = state_of(&gate, GPU);
    assert_eq!(dead.state, GpuState::Failed);
    assert_eq!(dead.evidence.len(), 2);
    assert_eq!(dead.evidence[0], LOG_UNREADABLE);
    assert!(dead.evidence[1].contains("config space"));
}

#[test]
fn the_config_space_is_read_only_while_the_gpu_is_awake() {
    for (power, expected, read) in [
        ("suspended", GpuState::Ok, false),
        ("suspending", GpuState::Ok, false),
        ("resuming", GpuState::Ok, false),
        ("unsupported", GpuState::Ok, false),
        ("active", GpuState::Failed, true),
    ] {
        let host = Host::new();
        host.gpu(GPU, Some("xe"), power, ALL_ONES);
        host.ring(&[]);
        let (gate, reader) = detect(&host, &[device(GPU)], &no_journal);
        assert_eq!(state_of(&gate, GPU).state, expected, "{power}");
        let asked = reader.asked.lock().unwrap();
        assert_eq!(asked.iter().any(|path| path.ends_with("/config")), read, "{power}");
    }
}

#[test]
fn an_awake_gpu_that_answers_is_ok() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", INTEL_IDS);
    host.ring(&[]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
}

#[test]
fn the_config_space_of_a_gpu_without_our_driver_is_not_read() {
    let host = Host::new();
    host.gpu(GPU, None, "active", ALL_ONES);
    host.gpu(OTHER, Some("vfio-pci"), "active", ALL_ONES);
    host.ring(&[]);
    let (gate, reader) = detect(&host, &[device(GPU), device(OTHER)], &no_journal);
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
    assert!(reader.asked.lock().unwrap().iter().all(|path| !path.contains("/config")));
}

#[test]
fn panic_on_warn_makes_a_wedged_gpu_block() {
    for (value, blocked) in [("1\n", true), ("0\n", false), ("", true), ("maybe", true)] {
        let host = Host::new();
        host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
        host.ring(&[(1_000_000, WEDGED)]);
        host.panic_on_warn(value);
        let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
        assert_eq!(state_of(&gate, GPU).state, GpuState::Wedged);
        assert_eq!(gate.verdict(Touch::AllGpus).is_some(), blocked, "{value:?}");
    }
}

#[test]
fn refresh_takes_in_only_the_new_lines() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, "boot")]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(gate.verdict(Touch::AllGpus), None);
    host.ring(&[(1_000_000, "boot"), (5_000_000, GT_FAILS)]);
    gate.refresh();
    assert_eq!(state_of(&gate, GPU).state, GpuState::Failed);
    // The same line again would repeat the evidence; the stamp moved past it.
    gate.refresh();
    assert_eq!(state_of(&gate, GPU).evidence.len(), 1);
}

#[test]
fn refresh_never_improves_a_gpu() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, GT_FAILS)]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    host.ring(&[(1_000_000, GT_FAILS), (2_000_000, GT_RESET), (3_000_000, REINIT)]);
    gate.refresh();
    assert_eq!(state_of(&gate, GPU).state, GpuState::Failed);
    // The reset that ended it at detection time would have counted; during a run it does not.
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, GT_FAILS), (2_000_000, REINIT)]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
}

#[test]
fn refresh_checks_the_config_space_again() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", INTEL_IDS);
    host.ring(&[]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
    put(host.dir.path(), &format!("devices/{GPU}/config"), ALL_ONES);
    gate.refresh();
    assert_eq!(state_of(&gate, GPU).state, GpuState::Failed);
    assert!(gate.verdict(Touch::Driver(state_of(&gate, GPU).bdf)).is_some());
}

#[test]
fn refresh_without_a_ring_buffer_checks_only_the_config_space() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", INTEL_IDS);
    let journal_runs = Cell::new(0);
    let journal = || {
        journal_runs.set(journal_runs.get() + 1);
        journal_with(&[])
    };
    let (gate, _) = detect(&host, &[device(GPU)], &journal);
    assert_eq!(journal_runs.get(), 1);
    put(host.dir.path(), &format!("devices/{GPU}/config"), ALL_ONES);
    gate.refresh();
    // The journal is too slow to run per group.
    assert_eq!(journal_runs.get(), 1);
    assert_eq!(state_of(&gate, GPU).state, GpuState::Failed);
}

#[test]
fn the_stamp_after_the_last_record_is_where_the_next_read_starts() {
    assert_eq!(stamp_after("[    1.000001] a\n[   12.500000] b\n"), Some(Duration::new(12, 500_001_000)));
    assert_eq!(stamp_after("[123456.000000] a\n"), Some(Duration::new(123_456, 1000)));
    assert_eq!(stamp_after("no stamp\n"), None);
    assert_eq!(stamp_after(""), None);
}

#[test]
fn a_poisoned_lock_is_not_a_panic() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    let gate = Arc::new(gate);
    let poisoner = Arc::clone(&gate);
    let _ = std::thread::spawn(move || {
        let _held = poisoner.inner.lock().unwrap();
        panic!("poison the lock");
    })
    .join();
    assert_eq!(gate.verdict(Touch::AllGpus), None);
    gate.refresh();
    assert_eq!(gate.states().len(), 1);
}

#[test]
fn a_panic_on_warn_that_cannot_be_read_counts_as_set() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, WEDGED)]);
    // No file at all.
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(gate.lock().panic_on_warn, PanicOnWarn::Unknown);
    assert!(gate.verdict(Touch::AllGpus).is_some());
    // A read that does not answer.
    let gate = detect_hung(&host, &[device(GPU)], &["panic_on_warn"]);
    assert_eq!(gate.lock().panic_on_warn, PanicOnWarn::Unknown);
    host.panic_on_warn("0\n");
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert_eq!(gate.lock().panic_on_warn, PanicOnWarn::Off);
}

#[test]
fn a_config_space_that_does_not_answer_fails_that_gpu_only() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", INTEL_IDS);
    host.gpu(OTHER, Some("xe"), "active", ALL_ONES);
    host.ring(&[]);
    let gate = detect_hung(&host, &[device(GPU), device(OTHER)], &[&format!("{GPU}/config")]);
    let hung = state_of(&gate, GPU);
    assert_eq!(hung.state, GpuState::Failed);
    assert_eq!(hung.evidence, ["PCI config space did not answer within 5 s"]);
    // The second GPU is still read, and still found dead.
    let dead = state_of(&gate, OTHER);
    assert_eq!(dead.state, GpuState::Failed);
    assert!(dead.evidence[0].contains("all ones"), "{:?}", dead.evidence);
}

#[test]
fn a_power_state_that_does_not_answer_fails_the_gpu_and_leaves_the_config_unread() {
    let host = Host::new();
    host.gpu(GPU, Some("i915"), "active", INTEL_IDS);
    host.ring(&[]);
    let reader =
        Arc::new(HangingReader { inner: FsReader::default(), hung: vec!["runtime_status".to_owned()] });
    let gate = LinuxGate::detect_with(&[device(GPU)], None, &host.paths(), reader.clone(), &no_journal);
    let state = state_of(&gate, GPU);
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence, ["runtime_status did not answer within 5 s"]);
    assert!(reader.inner.asked.lock().unwrap().iter().all(|path| !path.ends_with("/config")));
}

#[test]
fn a_hung_gpu_does_not_stop_the_refresh_of_the_others() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "active", INTEL_IDS);
    host.gpu(OTHER, Some("xe"), "active", INTEL_IDS);
    host.ring(&[]);
    let reader = Arc::new(HangingReader { inner: FsReader::default(), hung: Vec::new() });
    let gate =
        LinuxGate::detect_with(&[device(GPU), device(OTHER)], None, &host.paths(), reader, &no_journal);
    put(host.dir.path(), &format!("devices/{OTHER}/config"), ALL_ONES);
    gate.refresh();
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
    assert_eq!(state_of(&gate, OTHER).state, GpuState::Failed);
}

#[test]
fn each_gpu_has_a_guard_group_of_its_own() {
    let dir = format!("/sys/bus/pci/devices/{GPU}");
    assert_eq!(group_of(Path::new(&format!("{dir}/config"))), format!("gpu-state:{GPU}"));
    assert_eq!(group_of(Path::new(&format!("{dir}/power/runtime_status"))), format!("gpu-state:{GPU}"));
    assert_ne!(
        group_of(Path::new(&format!("/x/{OTHER}/config"))),
        group_of(Path::new(&format!("{dir}/config")))
    );
    assert_eq!(group_of(Path::new("/proc/sys/kernel/panic_on_warn")), "gpu-state");
}

#[test]
fn without_a_gpu_no_log_is_read() {
    let host = Host::new();
    host.ring(&[(1_000_000, GT_FAILS)]);
    let (gate, reader) = detect(&host, &[], &|| panic!("the journal is not needed"));
    assert!(gate.states().is_empty());
    assert_eq!(gate.verdict(Touch::AllGpus), None);
    // Only the sysctl was read.
    assert_eq!(reader.asked.lock().unwrap().len(), 1);
    let host = Host::new();
    let _ = detect(&host, &[], &|| panic!("the journal is not needed"));
}

#[test]
fn a_journal_cut_by_the_size_cap_keeps_the_newest_part() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    // Newest first, the last line cut through by the cap.
    let run = || ChildResult {
        outcome: ChildOutcome::Exited(0),
        output: format!("{GT_FAILS}\nolder line\nxe 0000:03:00.0: [drm] Initialized xe 1.1.0 for 000")
            .into_bytes(),
        truncated: true,
        elapsed: Duration::ZERO,
    };
    let (gate, _) = detect(&host, &[device(GPU)], &run);
    let state = state_of(&gate, GPU);
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence.len(), 2);
    assert!(state.evidence[0].contains("MMIO unreliable"));
    assert_eq!(state.evidence[1], "kernel log cut to the newest 64 MiB");
    // The journal that fits says nothing of the kind.
    let (gate, _) = detect(&host, &[device(GPU)], &|| journal_with(&["unrelated"]));
    assert!(state_of(&gate, GPU).evidence.is_empty());
}

#[test]
fn the_journal_is_replayed_oldest_first() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    // A failure and then the driver's re-initialisation: ok. The other way round: failed.
    let (gate, _) = detect(&host, &[device(GPU)], &|| journal_with(&[GT_FAILS, REINIT]));
    assert_eq!(state_of(&gate, GPU).state, GpuState::Ok);
    let (gate, _) = detect(&host, &[device(GPU)], &|| journal_with(&[REINIT, GT_FAILS]));
    assert_eq!(state_of(&gate, GPU).state, GpuState::Failed);
}

#[test]
fn the_detection_limit_covers_the_journal_and_two_reads() {
    assert!(DETECTION_LIMIT > JOURNAL_TIMEOUT + READ_LIMIT * 2);
}

/// Three GPUs: one failed and selected, one ok and not selected, one under another driver.
fn report_gate(host: &Host) -> LinuxGate {
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.gpu(OTHER, Some("xe"), "suspended", INTEL_IDS);
    host.gpu("0000:85:00.0", Some("vfio-pci"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, GT_FAILS)]);
    host.panic_on_warn("1\n");
    let gpus = [device(GPU), device(OTHER), device("0000:85:00.0")];
    detect_for(host, &gpus, Some(vec![PciAddress::parse(GPU).unwrap()]), &no_journal).0
}

#[test]
fn the_report_counts_the_states_and_names_the_ones_that_are_not_ok() {
    let host = Host::new();
    let report = report_gate(&host).report().unwrap();
    assert_eq!(
        report.lines().next().unwrap(),
        "result: 3 GPUs: 1 ok, 0 wedged, 1 failed, 0 without driver, 1 other driver; not ok: 0000:03:00.0 failed"
    );
}

#[test]
fn the_report_has_a_block_per_gpu_and_the_sysctl() {
    let host = Host::new();
    let report = report_gate(&host).report().unwrap();
    let block = report.split("\nGPU ").find(|block| block.starts_with(GPU)).unwrap();
    assert!(block.contains("  driver: xe\n  state: failed\n  selected by --device: yes\n"), "{block}");
    assert!(
        block.contains(
            "  evidence: [    1.000000] xe 0000:03:00.0: [drm] *ERROR* Tile0: GT0: Force wake domain"
        ),
        "{block}"
    );
    assert!(report.contains("GPU 0000:84:00.0\n  driver: xe\n  state: ok\n  selected by --device: no\n"));
    assert!(report.contains("GPU 0000:85:00.0\n  driver: vfio-pci\n  state: bound to another driver\n"));
    assert!(report.ends_with("\npanic_on_warn: 1\n"));
}

#[test]
fn the_report_without_a_device_selection_says_nothing_of_it() {
    let host = Host::new();
    host.gpu(GPU, None, "suspended", INTEL_IDS);
    host.ring(&[]);
    host.panic_on_warn("0\n");
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    let report = gate.report().unwrap();
    assert!(report.starts_with("result: 1 GPU: 1 ok, 0 wedged, 0 failed, 0 without driver\n"), "{report}");
    assert!(
        report.contains("GPU 0000:03:00.0\n  driver: none\n  state: ok\n\npanic_on_warn: 0\n"),
        "{report}"
    );
    assert!(!report.contains("--device"), "{report}");
}

#[test]
fn the_report_says_when_panic_on_warn_is_unknown() {
    let host = Host::new();
    host.gpu(GPU, None, "suspended", INTEL_IDS);
    host.ring(&[]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    assert!(gate.report().unwrap().ends_with("\npanic_on_warn: unknown, treated as 1\n"));
}

#[test]
fn the_report_is_taken_from_the_state_at_the_end() {
    let host = Host::new();
    host.gpu(GPU, Some("xe"), "suspended", INTEL_IDS);
    host.ring(&[(1_000_000, "boot")]);
    let (gate, _) = detect(&host, &[device(GPU)], &no_journal);
    host.ring(&[(1_000_000, "boot"), (9_000_000, WEDGED)]);
    let report = gate.report().unwrap();
    assert!(report.starts_with(
        "result: 1 GPU: 0 ok, 1 wedged, 0 failed, 0 without driver; not ok: 0000:03:00.0 wedged"
    ));
}

#[test]
fn the_states_row_reports_skips_or_says_why_not() {
    let host = Host::new();
    let gate: Arc<dyn DeviceGate> = Arc::new(report_gate(&host));
    let options = SourceOptions::default();
    let source = states_source(&options);
    assert_eq!(
        (source.rel_path.as_str(), source.profile, source.touch),
        (STATES_PATH, Profile::Minimal, Touch::None)
    );
    assert_eq!(source.gate, crate::bundle::source::Gate::None);

    let unset = states_output(&options.gate);
    assert_eq!(
        (unset[0].status, unset[0].reason.as_str()),
        (Status::Skipped, "not tracked: the GPU states were not read")
    );

    options.gate.set(GateState::Active(gate));
    let tracked = states_output(&options.gate);
    assert_eq!(tracked[0].status, Status::Collected);
    assert!(text_of(&tracked[0].data).starts_with("result: 3 GPUs:"));

    let off = SourceOptions::default();
    off.gate.set(GateState::Off("not tracked: --ignore-gpu-state was given".to_owned()));
    let skipped = states_output(&off.gate);
    assert_eq!(skipped[0].status, Status::Skipped);
    assert_eq!(skipped[0].reason, "not tracked: --ignore-gpu-state was given");
    assert!(skipped[0].data.is_empty());
}
