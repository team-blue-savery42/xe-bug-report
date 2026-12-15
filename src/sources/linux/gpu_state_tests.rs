// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/gpu_state.rs`.
//
// Every kernel string below was checked against Linux v7.4-rc7:
// - `[drm] Initialized %s %d.%d.%d for %s on minor %d`: drivers/gpu/drm/drm_drv.c
//   (`DRM_INFO`, prefix `[drm] ` only, the device name follows `for`).
// - `PCI error: detected state = %d`, `MMIO enabled`, `slot reset`, `resume`:
//   drivers/gpu/drm/xe/xe_pci_error.c (`xe_info`, so `xe <bdf>: [drm] ` in front). The permanent
//   failure channel state is `pci_channel_io_perm_failure = 3` in include/linux/pci.h.
// - `AER: device recovery successful|failed`: drivers/pci/pcie/err.c (`pci_info(bridge, ...)` with
//   `dev_fmt` "AER: ", so `<driver> <bridge>: AER: ` in front).
// - `PCODE: initialization timedout after %ld seconds`: drivers/gpu/drm/xe/xe_pcode.c, printed by
//   `xe_log_err` (drivers/gpu/drm/xe/xe_log.c: `*ERROR* SIGID=<n> (<err>) Tile<t>: PCODE: `).
// - `Force wake domain %d: %s. MMIO unreliable ...` and `Forcewake domain%s %#x failed to acknowledge
//   awake request`: drivers/gpu/drm/xe/xe_force_wake.c, printed with the `"Tile%u: "` and `"GT%u: "`
//   prefixes of xe_tile_printk.h and xe_gt_printk.h (the second is a WARN, so `[drm] ` follows
//   `<driver> <bdf>: ` as in drm_print.h `drm_WARN`).
// - `reset done` of a GT: drivers/gpu/drm/xe/xe_gt.c, via `xe_log_info(gt, GT, ...)`: location
//   prefix `Tile<t>: GT<n>: ` (xe_log.c `log_location_prefix`), then the component prefix `GT: `.
// - `Device declared wedged!` is logged with the `WEDGED: ` component prefix, severity `FATAL ` and
//   the error `(-EIO)` (xe_log.c `log_emit_dmesg`).
// - `probe with driver %s failed with error %d`: drivers/base/dd.c (`dev_err`).
// - `Device declared wedged!`: drivers/gpu/drm/xe/xe_device.c; `device wedged, needs recovery` and
//   `device wedged, but no recovery needed`: drivers/gpu/drm/drm_drv.c; `Failed to initialize GPU,
//   declaring it wedged!`: drivers/gpu/drm/i915/i915_gem.c.
// - `SURVIVABILITY: Boot Mode enabled!` and `Runtime Mode enabled!`:
//   drivers/gpu/drm/xe/xe_survivability_mode.c with the component prefix of xe_log.c.
//
// The SIGID numbers in the fixtures are illustrative; the code never reads them.

use super::*;

fn addr(text: &str) -> PciAddress {
    PciAddress::parse(text).unwrap()
}

fn gpu() -> DeviceState {
    DeviceState::new(addr("0000:03:00.0"), Some("xe".to_owned()))
}

const BRIDGE: &str = "0000:00:01.0";

fn replayed(lines: &[&str]) -> DeviceState {
    let mut state = gpu();
    replay(&mut state, &[addr(BRIDGE)], &lines.join("\n"));
    state
}

const INITIALIZED: &str = "[drm] Initialized xe 1.1.0 for 0000:03:00.0 on minor 0";
const DETECTED_FROZEN: &str = "xe 0000:03:00.0: [drm] PCI error: detected state = 2";
const DETECTED_DEAD: &str = "xe 0000:03:00.0: [drm] PCI error: detected state = 3";
const MMIO_ENABLED: &str = "xe 0000:03:00.0: [drm] PCI error: MMIO enabled";
const SLOT_RESET: &str = "xe 0000:03:00.0: [drm] PCI error: slot reset";
const RESUME: &str = "xe 0000:03:00.0: [drm] PCI error: resume";
const AER_OK: &str = "pcieport 0000:00:01.0: AER: device recovery successful";
const AER_FAILED: &str = "pcieport 0000:00:01.0: AER: device recovery failed";
const PCODE: &str = "xe 0000:03:00.0: [drm] *ERROR* SIGID=12 (-ETIMEDOUT) Tile0: PCODE: initialization timedout after 180 seconds";
const GT0_MMIO: &str = "xe 0000:03:00.0: [drm] *ERROR* Tile0: GT0: Force wake domain 0: wake. MMIO unreliable (forcewake register returns 0xFFFFFFFF)!";
const GT1_ACK: &str =
    "xe 0000:03:00.0: [drm] Tile0: GT1: Forcewake domain 0x1 failed to acknowledge awake request";
const GT0_RESET: &str = "xe 0000:03:00.0: [drm] SIGID=7 Tile0: GT0: GT: reset done";
const GT1_RESET: &str = "xe 0000:03:00.0: [drm] SIGID=7 Tile0: GT1: GT: reset done";
const PROBE_FAILED: &str = "xe 0000:03:00.0: probe with driver xe failed with error -5";
const WEDGED: &str = "xe 0000:03:00.0: [drm] *ERROR* SIGID=3 FATAL (-EIO) WEDGED: Device declared wedged!";
const WEDGED_EVENT: &str = "xe 0000:03:00.0: [drm] device wedged, needs recovery";
const SURVIVABILITY: &str = "xe 0000:03:00.0: [drm] SIGID=9 FATAL SURVIVABILITY: Boot Mode enabled!";

#[test]
fn a_gpu_with_nothing_against_it_is_ok() {
    let state = replayed(&["xe 0000:03:00.0: [drm] GT0: some other line", "unrelated text"]);
    assert_eq!(state.state, GpuState::Ok);
    assert_eq!(state.evidence, Vec::<String>::new());
}

#[test]
fn new_classifies_the_bound_driver() {
    assert_eq!(DeviceState::new(addr("0000:03:00.0"), None).state, GpuState::Ok);
    assert_eq!(DeviceState::new(addr("0000:03:00.0"), Some("i915".to_owned())).state, GpuState::Ok);
    assert_eq!(
        DeviceState::new(addr("0000:03:00.0"), Some("vfio-pci".to_owned())).state,
        GpuState::OtherDriver
    );
}

#[test]
fn the_pci_error_lines_fail_the_gpu() {
    for line in [DETECTED_FROZEN, MMIO_ENABLED, SLOT_RESET] {
        let state = replayed(&[line]);
        assert_eq!(state.state, GpuState::Failed, "{line}");
        assert_eq!(state.evidence, [line]);
    }
}

#[test]
fn a_permanent_pci_failure_survives_a_resume() {
    let state = replayed(&[DETECTED_DEAD, RESUME, AER_OK]);
    assert_eq!(state.state, GpuState::Failed);
}

#[test]
fn a_channel_state_with_more_digits_is_not_permanent() {
    let state = replayed(&["xe 0000:03:00.0: [drm] PCI error: detected state = 30", RESUME]);
    assert_eq!(state.state, GpuState::Ok);
}

#[test]
fn the_pcode_timeout_fails_the_gpu() {
    let state = replayed(&[PCODE]);
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence, [PCODE]);
}

#[test]
fn a_gt_that_stops_answering_fails_the_gpu() {
    assert_eq!(replayed(&[GT0_MMIO]).state, GpuState::Failed);
    assert_eq!(replayed(&[GT1_ACK]).state, GpuState::Failed);
}

#[test]
fn a_gt_reset_clears_only_that_gt() {
    let state = replayed(&[GT0_MMIO, GT1_ACK, GT0_RESET]);
    assert_eq!(state.state, GpuState::Failed);
    let state = replayed(&[GT0_MMIO, GT1_ACK, GT0_RESET, GT1_RESET]);
    assert_eq!(state.state, GpuState::Ok);
    assert_eq!(state.evidence, Vec::<String>::new());
}

#[test]
fn a_gt_reset_does_not_clear_other_failures() {
    assert_eq!(replayed(&[PCODE, GT0_MMIO, GT0_RESET]).state, GpuState::Failed);
    assert_eq!(replayed(&[DETECTED_FROZEN, GT0_MMIO, GT0_RESET]).state, GpuState::Failed);
}

#[test]
fn a_gt_reset_of_a_gt_that_never_failed_is_harmless() {
    assert_eq!(replayed(&[GT0_RESET]).state, GpuState::Ok);
    assert_eq!(replayed(&[GT0_MMIO, GT1_RESET]).state, GpuState::Failed);
}

#[test]
fn a_failed_probe_leaves_the_gpu_without_driver() {
    let state = replayed(&[PROBE_FAILED]);
    assert_eq!(state.state, GpuState::NoDriver);
    assert_eq!(state.evidence, [PROBE_FAILED]);
    let i915 = "i915 0000:03:00.0: probe with driver i915 failed with error -12";
    assert_eq!(replayed(&[i915]).state, GpuState::NoDriver);
}

#[test]
fn a_deferred_or_rejected_probe_is_not_a_failure() {
    let line = "xe 0000:03:00.0: probe with driver xe rejects match -19";
    assert_eq!(replayed(&[line]).state, GpuState::Ok);
}

#[test]
fn the_wedged_lines_wedge_the_gpu() {
    for line in [
        WEDGED,
        WEDGED_EVENT,
        "xe 0000:03:00.0: [drm] device wedged, but no recovery needed",
        "i915 0000:03:00.0: [drm] *ERROR* Failed to initialize GPU, declaring it wedged!",
        SURVIVABILITY,
        "xe 0000:03:00.0: [drm] SIGID=9 *ERROR* SURVIVABILITY: Runtime Mode enabled!",
    ] {
        let state = replayed(&[line]);
        assert_eq!(state.state, GpuState::Wedged, "{line}");
        assert_eq!(state.evidence, [line]);
    }
}

#[test]
fn wedged_does_not_hide_a_failure() {
    assert_eq!(replayed(&[GT0_MMIO, WEDGED]).state, GpuState::Failed);
    assert_eq!(replayed(&[WEDGED, GT0_MMIO]).state, GpuState::Failed);
}

#[test]
fn a_gt_reset_leaves_a_wedged_gpu_wedged() {
    assert_eq!(replayed(&[WEDGED, GT0_MMIO, GT0_RESET]).state, GpuState::Wedged);
}

#[test]
fn initialized_resets_the_gpu() {
    let state = replayed(&[PCODE, WEDGED, PROBE_FAILED, GT0_MMIO, DETECTED_DEAD, INITIALIZED]);
    assert_eq!(state.state, GpuState::Ok);
    assert_eq!(state.evidence, Vec::<String>::new());
    let after = replayed(&[PCODE, "[drm] Initialized i915 1.6.0 for 0000:03:00.0 on minor 1", WEDGED]);
    assert_eq!(after.state, GpuState::Wedged);
    assert_eq!(after.evidence, [WEDGED]);
}

#[test]
fn initialized_of_another_device_changes_nothing() {
    let state = replayed(&[PCODE, "[drm] Initialized xe 1.1.0 for 0000:03:00.1 on minor 1"]);
    assert_eq!(state.state, GpuState::Failed);
}

#[test]
fn a_resume_ends_the_recovery_failure() {
    for lines in
        [[DETECTED_FROZEN, MMIO_ENABLED, SLOT_RESET, RESUME], [DETECTED_FROZEN, AER_FAILED, AER_OK, RESUME]]
    {
        let state = replayed(&lines);
        assert_eq!(state.state, GpuState::Ok, "{lines:?}");
        assert_eq!(state.evidence, Vec::<String>::new());
    }
}

#[test]
fn a_successful_aer_recovery_ends_the_recovery_failure() {
    assert_eq!(replayed(&[AER_FAILED, AER_OK]).state, GpuState::Ok);
    assert_eq!(replayed(&[DETECTED_FROZEN, AER_OK]).state, GpuState::Ok);
}

#[test]
fn a_failed_aer_recovery_fails_the_gpu() {
    let state = replayed(&[AER_FAILED]);
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence, [AER_FAILED]);
}

#[test]
fn recovery_leaves_a_wedged_gpu_wedged() {
    let state = replayed(&[WEDGED, DETECTED_FROZEN, SLOT_RESET, RESUME]);
    assert_eq!(state.state, GpuState::Wedged);
    assert_eq!(state.evidence, [WEDGED, DETECTED_FROZEN, SLOT_RESET]);
    assert_eq!(state.reason(), Some(WEDGED));
    assert_eq!(replayed(&[WEDGED, AER_FAILED, AER_OK]).state, GpuState::Wedged);
}

#[test]
fn recovery_does_not_clear_other_failures() {
    assert_eq!(replayed(&[PCODE, DETECTED_FROZEN, RESUME]).state, GpuState::Failed);
    assert_eq!(replayed(&[GT0_MMIO, DETECTED_FROZEN, AER_OK]).state, GpuState::Failed);
}

#[test]
fn the_bridge_rule_needs_the_bridge_to_be_listed() {
    let mut state = gpu();
    replay(&mut state, &[], AER_FAILED);
    assert_eq!(state.state, GpuState::Ok);
    replay(&mut state, &[addr("0000:00:02.0")], AER_FAILED);
    assert_eq!(state.state, GpuState::Ok);
    replay(&mut state, &[addr(BRIDGE)], AER_FAILED);
    assert_eq!(state.state, GpuState::Failed);
}

#[test]
fn a_line_about_another_device_has_no_effect() {
    let others = [
        "xe 0000:03:00.1: [drm] PCI error: detected state = 3",
        "xe 0000:3a:00.0: [drm] PCI error: detected state = 3",
        "xe 0000:3a:00.0: [drm] *ERROR* Tile0: GT0: Force wake domain 0: wake. MMIO unreliable (forcewake register returns 0xFFFFFFFF)!",
        "xe 0000:03:00.1: probe with driver xe failed with error -5",
        "xe 0000:03:00.1: [drm] *ERROR* SIGID=3 FATAL (-EIO) Device declared wedged!",
        "xe 10000:03:00.0: [drm] PCI error: detected state = 3",
        "pcieport 0000:00:01.1: AER: device recovery failed",
    ];
    assert_eq!(replayed(&others).state, GpuState::Ok);
}

#[test]
fn a_wide_domain_is_matched_whole() {
    let mut state = DeviceState::new(addr("10000:03:00.0"), Some("xe".to_owned()));
    replay(&mut state, &[], "xe 0000:03:00.0: [drm] PCI error: detected state = 3");
    assert_eq!(state.state, GpuState::Ok);
    replay(&mut state, &[], "xe 10000:03:00.0: [drm] PCI error: detected state = 3");
    assert_eq!(state.state, GpuState::Failed);
}

#[test]
fn kmsg_and_journal_formats_both_match() {
    let kmsg = "6,1234,5678901,-;xe 0000:03:00.0: [drm] PCI error: detected state = 3";
    assert_eq!(replayed(&[kmsg]).state, GpuState::Failed);
    let journal_short = "Dec 15 10:11:12 host kernel: xe 0000:03:00.0: [drm] PCI error: detected state = 3";
    assert_eq!(replayed(&[journal_short]).state, GpuState::Failed);
    assert_eq!(replayed(&[DETECTED_DEAD]).state, GpuState::Failed);
}

#[test]
fn every_fixture_matches_in_kmsg_form() {
    let all = [
        INITIALIZED,
        DETECTED_FROZEN,
        DETECTED_DEAD,
        MMIO_ENABLED,
        SLOT_RESET,
        RESUME,
        AER_OK,
        AER_FAILED,
        PCODE,
        GT0_MMIO,
        GT1_ACK,
        GT0_RESET,
        GT1_RESET,
        PROBE_FAILED,
        WEDGED,
        WEDGED_EVENT,
        SURVIVABILITY,
    ];
    for line in all {
        let kmsg = format!("3,1234,5678901,-;{line}");
        for pair in [[line, GT0_MMIO], [GT0_MMIO, line]] {
            let prefixed = pair.map(|text| if text == line { kmsg.as_str() } else { text });
            assert_eq!(replayed(&pair).state, replayed(&prefixed).state, "{line}");
            assert_eq!(replayed(&pair).evidence.len(), replayed(&prefixed).evidence.len(), "{line}");
        }
    }
}

#[test]
fn a_failure_on_another_tile_is_tracked_per_gt() {
    let tile1 = "xe 0000:03:00.0: [drm] *ERROR* Tile1: GT2: Force wake domain 0: wake. MMIO unreliable (forcewake register returns 0xFFFFFFFF)!";
    let tile1_reset = "xe 0000:03:00.0: [drm] SIGID=7 Tile1: GT2: GT: reset done";
    assert_eq!(replayed(&[tile1]).state, GpuState::Failed);
    assert_eq!(replayed(&[tile1, tile1_reset]).state, GpuState::Ok);
    let both = replayed(&[GT0_MMIO, tile1, tile1_reset]);
    assert_eq!(both.state, GpuState::Failed);
    assert_eq!(both.reason(), Some(GT0_MMIO));
    assert_eq!(replayed(&[GT0_MMIO, tile1, GT0_RESET]).reason(), Some(tile1));
}

#[test]
fn the_reason_is_the_line_that_decides_the_state() {
    assert_eq!(replayed(&[PCODE, GT0_RESET]).reason(), Some(PCODE));
    assert_eq!(replayed(&[GT0_MMIO, DETECTED_FROZEN, AER_OK]).reason(), Some(GT0_MMIO));
    for later in [PROBE_FAILED, WEDGED] {
        let state = replayed(&[GT0_MMIO, later]);
        assert_eq!(state.state, GpuState::Failed);
        assert_eq!(state.reason(), Some(GT0_MMIO), "{later}");
    }
    assert_eq!(replayed(&[PROBE_FAILED, WEDGED]).reason(), Some(PROBE_FAILED));
    assert_eq!(replayed(&[GT0_MMIO, PCODE]).reason(), Some(PCODE));
    assert_eq!(replayed(&[PCODE, GT0_MMIO]).reason(), Some(GT0_MMIO));
}

#[test]
fn a_clearing_line_is_not_evidence() {
    let state = replayed(&[WEDGED, GT0_MMIO, GT0_RESET, DETECTED_FROZEN, RESUME]);
    assert_eq!(state.evidence, [WEDGED, GT0_MMIO, DETECTED_FROZEN]);
}

#[test]
fn a_bridge_that_is_not_above_the_gpu_does_not_clear_its_recovery() {
    let mut state = gpu();
    replay(&mut state, &[addr(BRIDGE)], AER_FAILED);
    let other = "pcieport 0000:00:01.1: AER: device recovery successful";
    replay(&mut state, &[addr(BRIDGE)], other);
    assert_eq!(state.state, GpuState::Failed);
    replay(&mut state, &[addr(BRIDGE)], AER_OK);
    assert_eq!(state.state, GpuState::Ok);
}

#[test]
fn the_gt_number_comes_from_the_gt_prefix_only() {
    let state = replayed(&["xe 0000:03:00.0: [drm] MMIO unreliable in IGT0: foo"]);
    assert_eq!(state.state, GpuState::Ok);
}

#[test]
fn evidence_keeps_the_newest_five_lines() {
    let lines: Vec<String> = (0..8)
        .map(|n| {
            format!("xe 0000:03:00.0: [drm] *ERROR* Tile0: GT0: Force wake domain {n}: wake. MMIO unreliable")
        })
        .collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let state = replayed(&refs);
    assert_eq!(state.evidence, lines[3..]);
}

#[test]
fn a_repeated_line_is_one_piece_of_evidence() {
    let state = replayed(&[GT0_MMIO, GT0_MMIO, GT0_MMIO]);
    assert_eq!(state.evidence, [GT0_MMIO]);
}

#[test]
fn evidence_lines_are_trimmed_and_cut() {
    let long = format!("  xe 0000:03:00.0: [drm] PCI error: detected state = 3 {}  ", "x".repeat(1000));
    let state = replayed(&[&long]);
    let kept = &state.evidence[0];
    assert!(kept.starts_with("xe 0000:03:00.0"));
    assert!(kept.ends_with(" ..."));
    assert_eq!(kept.chars().count(), crate::sources::linux::extract::LINE_MAX_CHARS + " ...".len());
}

#[test]
fn ignoring_resets_keeps_every_failure() {
    let mut state = gpu();
    let log = [GT0_MMIO, GT0_RESET, DETECTED_FROZEN, RESUME, AER_OK, WEDGED, INITIALIZED].join("\n");
    replay_with(&mut state, &[addr(BRIDGE)], &log, Resets::Ignore);
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence, [GT0_MMIO, DETECTED_FROZEN, WEDGED]);
    assert_eq!(state.reason(), Some(DETECTED_FROZEN));
}

#[test]
fn ignoring_resets_keeps_a_failed_probe_and_the_evidence() {
    let mut state = gpu();
    let log = [PROBE_FAILED, INITIALIZED].join("\n");
    replay_with(&mut state, &[], &log, Resets::Ignore);
    assert_eq!(state.state, GpuState::NoDriver);
    assert_eq!(state.evidence, [PROBE_FAILED]);
    replay(&mut state, &[], INITIALIZED);
    assert_eq!(state.state, GpuState::Ok);
}

#[test]
fn a_gpu_bound_to_another_driver_is_never_judged() {
    let mut state = DeviceState::new(addr("0000:03:00.0"), Some("vfio-pci".to_owned()));
    replay(&mut state, &[], &[DETECTED_DEAD, PCODE].join("\n"));
    assert_eq!(state.state, GpuState::OtherDriver);
}

#[test]
fn mark_failed_records_a_check() {
    let mut state = gpu();
    state.mark_failed("PCI config space reads all ones");
    assert_eq!(state.state, GpuState::Failed);
    assert_eq!(state.evidence, ["PCI config space reads all ones"]);
    replay(&mut state, &[], &[RESUME, GT0_RESET].join("\n"));
    assert_eq!(state.state, GpuState::Failed);
    replay(&mut state, &[], INITIALIZED);
    assert_eq!(state.state, GpuState::Ok);
}

#[test]
fn config_space_all_ones_is_dead() {
    let evidence = config_space_dead(&[0xff, 0xff, 0xff, 0xff]).unwrap();
    assert!(evidence.contains("all ones"));
    assert!(config_space_dead(&[0xff, 0xff, 0xff, 0xff, 0x00, 0x00]).is_some());
}

#[test]
fn config_space_with_a_vendor_id_is_alive() {
    assert_eq!(config_space_dead(&[0x86, 0x80, 0x9a, 0xe2]), None);
    assert_eq!(config_space_dead(&[0xff, 0xff, 0xff, 0xfe]), None);
}

#[test]
fn short_config_space_is_not_judged() {
    assert_eq!(config_space_dead(&[]), None);
    assert_eq!(config_space_dead(&[0xff, 0xff, 0xff]), None);
}

#[test]
fn state_labels_read_in_a_sentence() {
    assert_eq!(GpuState::Failed.to_string(), "failed");
    assert_eq!(GpuState::Wedged.to_string(), "wedged");
    assert_eq!(GpuState::NoDriver.to_string(), "without driver");
    assert_eq!(GpuState::Ok.to_string(), "ok");
    assert_eq!(GpuState::OtherDriver.to_string(), "bound to another driver");
    assert!(GpuState::Ok < GpuState::Wedged && GpuState::Wedged < GpuState::Failed);
}

/// A GPU at `bdf` whose driver logged `texts`, built the way the collector builds it.
fn device(bdf: &str, driver: Option<&str>, texts: &[&str]) -> DeviceState {
    let mut device = DeviceState::new(addr(bdf), driver.map(str::to_owned));
    let log: Vec<String> = texts.iter().map(|text| format!("xe {bdf}: [drm] {text}")).collect();
    replay(&mut device, &[], &log.join("\n"));
    device
}

const EARLIER: &str = "PCI error: MMIO enabled";
const LAST: &str = "PCI error: slot reset";
const READ_REASON: &str = "not read: GPU 0000:03:00.0 is failed (xe 0000:03:00.0: [drm] PCI error: slot reset); reading it through the driver can hang or crash the host (--ignore-gpu-state reads it anyway)";
const RUN_REASON: &str = "not run: it opens every GPU, and GPU 0000:03:00.0 is failed (xe 0000:03:00.0: [drm] PCI error: slot reset); this can hang or crash the host (--ignore-gpu-state runs it anyway)";
const WEDGED_TEXT: &str = "device wedged, needs recovery";
const PROBE_TEXT: &str = "probe with driver xe failed with error -5";

#[test]
fn a_driver_source_is_blocked_by_its_own_failed_gpu() {
    let states = [device("0000:03:00.0", Some("xe"), &[EARLIER, LAST])];
    let touch = Touch::Driver(addr("0000:03:00.0"));
    assert_eq!(verdict(&states, false, touch).as_deref(), Some(READ_REASON));
    assert_eq!(verdict(&states, true, touch).as_deref(), Some(READ_REASON));
}

#[test]
fn a_driver_source_is_blocked_by_a_gpu_without_driver() {
    let states = [device("0000:03:00.0", None, &[PROBE_TEXT])];
    assert_eq!(states[0].state, GpuState::NoDriver);
    let reason = verdict(&states, false, Touch::Driver(addr("0000:03:00.0"))).unwrap();
    assert_eq!(
        reason,
        "not read: GPU 0000:03:00.0 is without driver (xe 0000:03:00.0: [drm] probe with driver xe failed with \
         error -5); reading it through the driver can hang or crash the host (--ignore-gpu-state reads it anyway)"
    );
}

#[test]
fn a_failed_probe_after_a_failure_keeps_the_failure_reason() {
    let states = [device("0000:03:00.0", Some("xe"), &[LAST, PROBE_TEXT])];
    let reason = verdict(&states, false, Touch::Driver(addr("0000:03:00.0"))).unwrap();
    assert_eq!(reason, READ_REASON);
}

#[test]
fn a_wedged_gpu_blocks_a_driver_source_only_with_panic_on_warn() {
    let states = [device("0000:03:00.0", Some("xe"), &[WEDGED_TEXT])];
    let touch = Touch::Driver(addr("0000:03:00.0"));
    assert_eq!(verdict(&states, false, touch), None);
    let reason = verdict(&states, true, touch).unwrap();
    assert!(
        reason.starts_with(
            "not read: GPU 0000:03:00.0 is wedged (xe 0000:03:00.0: [drm] device wedged, needs recovery); "
        ),
        "{reason}"
    );
}

#[test]
fn a_driver_source_ignores_other_gpus_and_healthy_ones() {
    let states = [
        device("0000:03:00.0", Some("xe"), &[]),
        device("0000:04:00.0", Some("xe"), &[LAST]),
        device("0000:05:00.0", Some("vfio-pci"), &[LAST]),
    ];
    assert_eq!(states[2].state, GpuState::OtherDriver);
    assert_eq!(verdict(&states, true, Touch::Driver(addr("0000:03:00.0"))), None);
    assert_eq!(verdict(&states, true, Touch::Driver(addr("0000:05:00.0"))), None);
    assert_eq!(verdict(&states, true, Touch::Driver(addr("0000:06:00.0"))), None);
    assert!(verdict(&states, true, Touch::Driver(addr("0000:04:00.0"))).is_some());
}

#[test]
fn an_all_gpus_source_is_blocked_by_any_failed_gpu() {
    let states =
        [device("0000:02:00.0", Some("xe"), &[]), device("0000:03:00.0", Some("xe"), &[EARLIER, LAST])];
    assert_eq!(verdict(&states, false, Touch::AllGpus).as_deref(), Some(RUN_REASON));
    let i915 = [device("0000:03:00.0", Some("i915"), &[EARLIER, LAST])];
    assert_eq!(verdict(&i915, false, Touch::AllGpus).as_deref(), Some(RUN_REASON));
}

#[test]
fn an_all_gpus_source_is_blocked_by_a_wedged_gpu_only_with_panic_on_warn() {
    let states = [device("0000:03:00.0", Some("xe"), &[WEDGED_TEXT])];
    assert_eq!(verdict(&states, false, Touch::AllGpus), None);
    assert_eq!(
        verdict(&states, true, Touch::AllGpus).as_deref(),
        Some(
            "not run: it opens every GPU, and GPU 0000:03:00.0 is wedged (xe 0000:03:00.0: [drm] device wedged, \
             needs recovery); this can hang or crash the host (--ignore-gpu-state runs it anyway)"
        )
    );
}

#[test]
fn an_all_gpus_source_ignores_gpus_that_are_not_bound_to_xe_or_i915() {
    let states = [
        device("0000:03:00.0", None, &[PROBE_TEXT]),
        device("0000:04:00.0", Some("vfio-pci"), &[LAST]),
        device("0000:05:00.0", None, &[LAST]),
    ];
    assert_eq!(verdict(&states, true, Touch::AllGpus), None);
}

#[test]
fn a_source_that_touches_nothing_is_never_blocked() {
    let states = [device("0000:03:00.0", Some("xe"), &[LAST])];
    assert_eq!(verdict(&states, true, Touch::None), None);
    assert_eq!(verdict(&[], true, Touch::AllGpus), None);
}

#[test]
fn a_reason_without_a_line_drops_the_parenthesis() {
    let mut state = DeviceState::new(addr("0000:03:00.0"), Some("xe".to_owned()));
    state.mark_failed("");
    let reason = verdict(&[state], false, Touch::AllGpus).unwrap();
    assert!(
        reason.starts_with("not run: it opens every GPU, and GPU 0000:03:00.0 is failed; this can"),
        "{reason}"
    );
}

#[test]
fn the_reason_names_the_first_blocking_gpu() {
    let states =
        [device("0000:03:00.0", Some("xe"), &[EARLIER]), device("0000:04:00.0", Some("xe"), &[LAST])];
    let reason = verdict(&states, false, Touch::AllGpus).unwrap();
    assert!(
        reason.contains("GPU 0000:03:00.0 is failed (xe 0000:03:00.0: [drm] PCI error: MMIO enabled)"),
        "{reason}"
    );
}

#[test]
fn a_replayed_state_feeds_the_verdict() {
    let state = replayed(&[GT0_MMIO]);
    let reason = verdict(std::slice::from_ref(&state), false, Touch::Driver(state.bdf)).unwrap();
    assert!(reason.contains("is failed (xe 0000:03:00.0: [drm] *ERROR* Tile0: GT0:"), "{reason}");
}
