// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/debugfs.rs`.

use super::*;
use crate::procio::PrivateTempDir;
use std::sync::Arc;
use std::time::Duration;

/// Reads real files with std, for tests on temporary directories.
struct FsReader;
impl Reader for FsReader {
    fn read(&self, path: &Path, max: Bytes, _keep: Keep) -> ReadResult {
        match fs::read(path) {
            Ok(mut data) => {
                let truncated = data.len() as u64 > max.get();
                data.truncate(max.get() as usize);
                ReadResult { outcome: ReadOutcome::Read, data, truncated, ..ReadResult::default() }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                ReadResult { outcome: ReadOutcome::Missing, ..Default::default() }
            }
            Err(e) => ReadResult { outcome: ReadOutcome::Failed, error: e.to_string(), ..Default::default() },
        }
    }
}

fn touch(root: &Path, rel: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x").unwrap();
}

#[test]
fn glob_matching_is_segment_local_star_only() {
    assert!(glob_match("gt*", "gt0"));
    assert!(glob_match("*", "anything"));
    assert!(glob_match("*", ""));
    assert!(glob_match("*_freq", "min_freq"));
    assert!(glob_match("a*b*c", "aXXbYYc"));
    assert!(!glob_match("a*b*c", "aXXbYY"));
    assert!(!glob_match("gt*", "tile0"));
    assert!(glob_match("exact", "exact"));
    assert!(!glob_match("exact", "exactly"));
    assert!(!glob_match("a?", "ab"));
    assert!(glob_match("**", "x"));
    assert!(!glob_match("", "x"));
    assert!(glob_match("", ""));
}

#[test]
fn debugfs_allowlist_never_reaches_the_denylist() {
    let patterns = debugfs_patterns();
    for pattern in patterns.iter().chain(&guc_log_patterns()) {
        for part in pattern.split('/') {
            assert!(!is_denied_debugfs_name(part), "{pattern}");
        }
        for bad in ["forcewake", "wedged", "force", "fail_", "reset", "inject", "dmesg", "lfd"] {
            assert!(!pattern.contains(bad), "{pattern}");
        }
        assert!(!pattern.contains(".."), "{pattern}");
    }
    // The GuC log is a source of its own, in both layouts.
    assert!(!patterns.iter().any(|p| p.contains("guc_log")));
    assert_eq!(guc_log_patterns(), ["gt*/uc/guc_log", "tile*/gt*/uc/guc_log"]);
    // Each GT file is looked for in both layouts.
    for name in [
        "gt*/hw_engines",
        "tile*/gt*/hw_engines",
        "gt*/uc/gsc_info",
        "tile*/gt*/uc/guc_pc",
        "tile*/vram_mm",
        "vram_bad_pages",
    ] {
        assert!(patterns.iter().any(|p| p == name), "{name}");
    }
    // Names the driver does not have are no longer asked for.
    assert!(!patterns.iter().any(|p| p == "clients" || p.ends_with("/pat")));
    assert!(patterns.iter().any(|p| p == "gt*/pat_sw_config"));
    for denied in [
        "forcewake_all",
        "wedged_mode",
        "force_reset",
        "fail_gt",
        "gt_reset",
        "reset",
        "inject_fault",
        "ras_inject",
        "i915_dp_force_link_rate",
        "i915_dp_force_link_retrain",
        "guc_log_dmesg",
        "guc_log_lfd",
    ] {
        assert!(is_denied_debugfs_name(denied), "{denied}");
    }
    for allowed in
        ["info", "name", "hw_engines", "guc_log", "gt0", "register-save-restore", "i915_display_info"]
    {
        assert!(!is_denied_debugfs_name(allowed), "{allowed}");
    }
}

#[test]
fn pattern_expansion_returns_only_allowed_regular_files() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = dir.path();
    touch(root, "name");
    touch(root, "gt0/uc/guc_info");
    touch(root, "gt0/hw_engines");
    touch(root, "gt0/force_reset");
    touch(root, "gt1/hw_engines");
    std::os::unix::fs::symlink("gt0/hw_engines", root.join("info")).unwrap();
    // A symlinked directory is not entered either.
    std::os::unix::fs::symlink("gt0", root.join("gt9")).unwrap();

    let mut files = Vec::new();
    expand_pattern(root, Path::new(""), "gt*/hw_engines", &mut files);
    assert_eq!(files, [PathBuf::from("gt0/hw_engines"), PathBuf::from("gt1/hw_engines")]);

    files.clear();
    expand_pattern(root, Path::new(""), "info", &mut files);
    assert!(files.is_empty(), "a symlink is never returned");
    expand_pattern(root, Path::new(""), "gt*/force_reset", &mut files);
    assert!(files.is_empty(), "denied at the last component");
    expand_pattern(root, Path::new(""), "name", &mut files);
    assert_eq!(files, [PathBuf::from("name")]);

    assert_eq!(expand_component(&root.join("gt0"), "*"), ["hw_engines", "uc"]);
    assert!(expand_component(root, "wedged_mode").is_empty());
}

#[test]
fn debugfs_builtin_reads_only_allowlisted_files() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = dir.path();
    let bdf = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };
    let dev = root.join("0000:03:00.0");
    touch(&dev, "name");
    touch(&dev, "gt0/hw_engines");
    touch(&dev, "gt0/uc/guc_log");
    touch(&dev, "gt0/force_reset");
    touch(&dev, "wedged_mode");
    touch(&dev, "not-on-the-list");
    let rel = "devices/0000-03-00.0/debugfs/";
    touch(&dev, "gt0/uc/guc_log_dmesg");
    touch(&dev, "tile0/gt0/hw_engines");
    touch(&dev, "tile0/vram_mm");
    touch(&dev, "i915_dp_force_link_rate");
    touch(&dev, "i915_psr_status");
    let names: Vec<String> =
        debugfs_builtin(&FsReader, root, rel, &bdf).into_iter().map(|p| p.rel_path).collect();
    // Device files first, then the tile files, then the GT files of both layouts; no GuC log.
    assert_eq!(
        names,
        [
            format!("{rel}name"),
            format!("{rel}i915_psr_status"),
            format!("{rel}tile0/vram_mm"),
            format!("{rel}gt0/hw_engines"),
            format!("{rel}tile0/gt0/hw_engines"),
        ]
    );
    let guc = "devices/0000-03-00.0/guc-log/";
    let names: Vec<String> =
        guc_log_builtin(&FsReader, root, guc, &bdf).into_iter().map(|p| p.rel_path).collect();
    assert_eq!(names, [format!("{guc}gt0/uc/guc_log")]);
    touch(&root.join("0000:04:00.0"), "name");
    let other = PciAddress { bus: 4, ..bdf };
    let none = guc_log_builtin(&FsReader, root, guc, &other);
    assert_eq!(none[0].reason, "the driver has no GuC log in debugfs");
}

#[test]
fn a_debugfs_directory_without_any_listed_file_is_skipped_with_a_reason() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let bdf = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };
    touch(&dir.path().join("0000:03:00.0"), "not-on-the-list");
    let out = debugfs_builtin(&FsReader, dir.path(), "d/", &bdf);
    assert_eq!((out.len(), out[0].status), (1, Status::Skipped));
    assert!(out[0].reason.contains("none of the listed debugfs files"), "{}", out[0].reason);
}

#[test]
fn debugfs_lookup_falls_back_to_the_name_file() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = dir.path();
    let bdf = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };
    fs::create_dir_all(root.join("0")).unwrap();
    fs::write(root.join("0/name"), "xe dev=0000:84:00.0 unique=x\n").unwrap();
    fs::create_dir_all(root.join("1")).unwrap();
    fs::write(root.join("1/name"), "xe dev=0000:03:00.0 unique=y\n").unwrap();
    assert!(
        matches!(find_debugfs_dir(&FsReader, root, &bdf), DebugfsLookup::Found(p) if p == root.join("1"))
    );
    let other = PciAddress { domain: 0, bus: 9, device: 0, function: 0 };
    assert!(matches!(find_debugfs_dir(&FsReader, root, &other), DebugfsLookup::NotFound));
    let missing = root.join("absent");
    assert!(matches!(find_debugfs_dir(&FsReader, &missing, &bdf), DebugfsLookup::Error(_)));
    let out = debugfs_builtin(&FsReader, &missing, "d/", &bdf);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].rel_path, "d/");
    assert_eq!(out[0].status, Status::Skipped);
    assert_eq!(out[0].reason, "debugfs is not mounted");
}

#[test]
fn coredumps_are_taken_for_the_failing_device_only() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = root.join("class");
    for (name, device) in [("devcd2", "0000:03:00.0"), ("devcd1", "0000:03:00.0"), ("devcd3", "0000:84:00.0")]
    {
        let dev = root.join("devices").join(device);
        fs::create_dir_all(&dev).unwrap();
        fs::create_dir_all(class.join(name)).unwrap();
        fs::write(class.join(name).join("data"), format!("dump of {name}")).unwrap();
        std::os::unix::fs::symlink(&dev, class.join(name).join("failing_device")).unwrap();
    }
    fs::create_dir_all(class.join("other")).unwrap();
    let bdf = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };
    let out = run(&class, "dumps/0000-03-00.0/", &bdf, true, denied_kmsg());
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].rel_path, "dumps/0000-03-00.0/devcoredump-0.txt");
    assert_eq!(out[0].data, b"dump of devcd1");
    assert_eq!(out[1].rel_path, "dumps/0000-03-00.0/devcoredump-1.txt");
    assert_eq!(out[2].rel_path, "dumps/0000-03-00.0/devcoredump-index.txt");
    let absent = root.join("absent");
    assert!(run(&absent, "d/", &bdf, true, denied_kmsg()).is_empty());
}

fn denied_kmsg() -> KmsgRead {
    KmsgRead { status: KmsgStatus::Denied, text: String::new() }
}

fn run(class: &Path, rel: &str, bdf: &PciAddress, xe_bound: bool, log: KmsgRead) -> Vec<Produced> {
    let log = Arc::new(log);
    let index = IndexInputs { xe_bound, kmsg: &|| Arc::clone(&log), clocks: &clocks };
    devcoredump_builtin(&FsReader, class, rel, bdf, &index)
}

fn clocks() -> Clocks {
    let secs = Duration::from_secs;
    Clocks { realtime: secs(10_000), monotonic: secs(1000), boottime: secs(1000), utc_offset_secs: 0 }
}

/// A class directory with a dump `devcd<N>` for each `(N, device)`, every one holding `data`.
fn class_with(root: &Path, dumps: &[(u32, &str)], data: &str) -> PathBuf {
    let class = root.join("class");
    for (number, device) in dumps {
        let dev = root.join("devices").join(device);
        fs::create_dir_all(&dev).unwrap();
        let entry = class.join(format!("devcd{number}"));
        fs::create_dir_all(&entry).unwrap();
        fs::write(entry.join("data"), data).unwrap();
        std::os::unix::fs::symlink(&dev, entry.join("failing_device")).unwrap();
    }
    class
}

fn index_of(out: &[Produced]) -> String {
    let index = out.iter().find(|p| p.rel_path.ends_with("devcoredump-index.txt")).unwrap();
    assert_eq!(index.status, Status::Collected);
    String::from_utf8_lossy(&index.data).into_owned()
}

fn read_log(text: &str) -> KmsgRead {
    KmsgRead { status: KmsgStatus::Read, text: text.to_owned() }
}

const CREATED_LOG: &str = "\
[  100.000000] xe 0000:03:00.0: [drm] Xe device coredump has been created
[  900.000000] xe 0000:03:00.0: [drm] Xe device coredump has been created
[  901.000000] xe 0000:84:00.0: [drm] Xe device coredump has been created
";

const BDF: PciAddress = PciAddress { domain: 0, bus: 3, device: 0, function: 0 };

#[test]
fn the_index_pairs_the_present_dump_with_the_newest_created_line() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    // devcd10 sorts before devcd9 as text; the order is the number's.
    let class = class_with(&root, &[(10, "0000:03:00.0"), (9, "0000:84:00.0")], "dump");
    let out = run(&class, "dumps/x/", &BDF, true, read_log(CREATED_LOG));
    assert_eq!(out.len(), 2);
    assert_eq!(
        index_of(&out),
        "result: 1 device coredumps present, 1 created this boot and no longer present\n\
         devcd10: 4 B, created 1970-01-01T02:45:00Z (1 min ago) per the kernel log\n\
         created 1970-01-01T02:31:40Z (15 min ago), not present (expired, released, or not kept)\n"
    );
}

#[test]
fn the_index_uses_the_dump_header_and_notes_a_dump_without_a_line() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let header = "**** Xe Device Coredump ****\nSnapshot time: 9700.000000000\n";
    let class = class_with(&root, &[(1, "0000:03:00.0")], header);
    let out = run(&class, "dumps/x/", &BDF, true, read_log(""));
    assert!(index_of(&out).contains("created 1970-01-01T02:41:40Z (5 min ago) per the dump header"));
    let class = class_with(&root, &[(2, "0000:03:00.0")], "dump");
    fs::remove_dir_all(class.join("devcd1")).unwrap();
    let out = run(&class, "dumps/x/", &BDF, true, read_log(""));
    assert!(index_of(&out).contains("devcd2: 4 B, no matching kernel log line"));
}

#[test]
fn created_lines_alone_make_an_index_and_nothing_at_all_makes_none() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = class_with(&root, &[(1, "0000:84:00.0")], "dump");
    let out = run(&class, "dumps/x/", &BDF, true, read_log(CREATED_LOG));
    assert_eq!(out.len(), 1, "no dump of this device, so only the index");
    assert!(index_of(&out).starts_with("result: 0 device coredumps present, 2 created this boot"));
    assert!(run(&class, "dumps/x/", &BDF, true, read_log("")).is_empty());
    assert!(run(&class, "dumps/x/", &BDF, true, denied_kmsg()).is_empty());
}

#[test]
fn two_dumps_of_one_device_are_numbered_and_paired_in_creation_order() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = class_with(&root, &[(10, "0000:03:00.0"), (9, "0000:03:00.0")], "dump");
    let out = run(&class, "dumps/x/", &BDF, true, read_log(CREATED_LOG));
    assert_eq!(out[0].rel_path, "dumps/x/devcoredump-0.txt");
    assert_eq!(out[2].rel_path, "dumps/x/devcoredump-index.txt");
    assert_eq!(
        index_of(&out),
        "result: 2 device coredumps present, 0 created this boot and no longer present\n\
         devcd9: 4 B, created 1970-01-01T02:31:40Z (15 min ago) per the kernel log\n\
         devcd10: 4 B, created 1970-01-01T02:45:00Z (1 min ago) per the kernel log\n"
    );
}

#[test]
fn the_log_is_read_only_for_xe_or_a_dump_and_the_clocks_after_it() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = class_with(&root, &[(1, "0000:84:00.0")], "dump");
    let order = std::cell::RefCell::new(Vec::new());
    let kmsg = || {
        order.borrow_mut().push("kmsg");
        Arc::new(read_log(CREATED_LOG))
    };
    let clock = || {
        order.borrow_mut().push("clocks");
        clocks()
    };
    let index = IndexInputs { xe_bound: false, kmsg: &kmsg, clocks: &clock };
    assert!(devcoredump_builtin(&FsReader, &class, "dumps/x/", &BDF, &index).is_empty());
    assert!(order.borrow().is_empty(), "not on xe and no dump of its own: no log read");
    let index = IndexInputs { xe_bound: true, ..index };
    devcoredump_builtin(&FsReader, &class, "dumps/x/", &BDF, &index);
    assert_eq!(*order.borrow(), ["kmsg", "clocks"]);
}

#[test]
fn a_disabled_class_is_read_from_the_class_directory() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = class_with(&root, &[(1, "0000:84:00.0")], "dump");
    fs::write(class.join("disabled"), "1\n").unwrap();
    let out = run(&class, "dumps/x/", &BDF, true, read_log(CREATED_LOG));
    assert!(index_of(&out).contains("note: devcoredump is disabled"));
}

#[test]
fn a_device_is_on_xe_when_its_driver_link_says_so() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let device = root.join("dev");
    fs::create_dir_all(root.join("drivers/xe")).unwrap();
    fs::create_dir_all(&device).unwrap();
    assert!(!bound_to_xe(&device));
    std::os::unix::fs::symlink(root.join("drivers/xe"), device.join("driver")).unwrap();
    assert!(bound_to_xe(&device));
}

#[test]
fn a_denied_kernel_log_is_said_in_the_index() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let class = class_with(&root, &[(1, "0000:03:00.0")], "dump");
    let out = run(&class, "dumps/x/", &BDF, true, denied_kmsg());
    assert_eq!(out.len(), 2);
    assert!(index_of(&out).starts_with("result: 1 device coredumps present, kernel log not readable"));
}

#[test]
fn i915_error_state_is_taken_only_when_one_was_saved() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let device = fs::canonicalize(dir.path()).unwrap();
    assert!(i915_error_state(&FsReader, &device, "dumps/x/").is_empty(), "no drm directory");
    for card in ["card0", "card1", "card1-DP-1", "renderD128"] {
        fs::create_dir_all(device.join("drm").join(card)).unwrap();
    }
    fs::write(device.join("drm/card0/error"), "No error state collected\n").unwrap();
    fs::write(device.join("drm/card1/error"), "GPU HANG: ecode 12:1:85dffffb\n").unwrap();
    fs::write(device.join("drm/card1-DP-1/error"), "not an error state").unwrap();
    let out = i915_error_state(&FsReader, &device, "dumps/x/");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].rel_path, "dumps/x/i915-error-state-1.txt");
    assert_eq!(out[0].data, b"GPU HANG: ecode 12:1:85dffffb\n");
    assert_eq!(out[0].status, Status::Collected);
}

#[test]
fn reads_become_artifacts() {
    let ok =
        ReadResult { outcome: ReadOutcome::Read, data: b"x".to_vec(), truncated: true, ..Default::default() };
    let p = from_read("a".into(), ok).unwrap();
    assert_eq!(p.status, Status::Truncated);
    assert_eq!(p.reason, "larger than the size cap");
    let denied =
        from_read("a".into(), ReadResult { outcome: ReadOutcome::Denied, ..Default::default() }).unwrap();
    assert_eq!((denied.status, denied.reason.as_str()), (Status::Skipped, "needs root"));
    assert!(
        from_read("a".into(), ReadResult { outcome: ReadOutcome::Missing, ..Default::default() }).is_none()
    );
    let failed = from_read(
        "a".into(),
        ReadResult { outcome: ReadOutcome::Failed, error: "I/O error".into(), ..Default::default() },
    )
    .unwrap();
    assert_eq!((failed.status, failed.reason.as_str()), (Status::Failed, "I/O error"));
    // ENODEV: the driver has the file, the device lacks what it describes (eDP PSR without eDP).
    let no_device = ReadResult {
        outcome: ReadOutcome::Failed,
        error: "No such device (os error 19)".into(),
        os_error: Some(crate::sys::unix::ENODEV),
        ..Default::default()
    };
    let skipped = from_read("a".into(), no_device).unwrap();
    assert_eq!(
        (skipped.status, skipped.reason.as_str()),
        (Status::Skipped, "not supported by this device (ENODEV)")
    );
}
