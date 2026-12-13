// SPDX-License-Identifier: MIT
//! Unit tests for `src/diff.rs`. The bundles are built from entry texts as the sources write them.

use std::time::SystemTime;

use super::*;
use crate::archive::zip::ZipWriter;

fn manifest(version: &str, sources: &[(&str, &str)]) -> String {
    let sources: Vec<serde_json::Value> = sources
        .iter()
        .map(|(path, status)| serde_json::json!({"path": path, "status": status, "reason": "37 of 38 files denied"}))
        .collect();
    serde_json::json!({
        "schema": 1,
        "tool": {"version": version},
        "created": "2026-12-13T18:00:00Z",
        "os": "CachyOS",
        "profile": "default",
        "sources": sources,
    })
    .to_string()
}

fn contents(files: &[(&str, &str)]) -> Contents {
    Contents {
        names: files.iter().map(|(name, _)| (*name).to_owned()).collect(),
        files: files.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect(),
    }
}

#[test]
fn values_packages_and_measurements_are_read_as_meant() {
    let pairs = values("NAME=\"CachyOS\"\nrelease: 7.3.5\nkey: a=b\nnot a pair\nNAME=again\n");
    assert_eq!(pairs["NAME"], "CachyOS");
    assert_eq!(pairs["release"], "7.3.5");
    assert_eq!(pairs["key"], "a=b");
    assert_eq!(pairs.len(), 3);
    let dpkg = packages("intel-opencl-icd\t25.05.32567-1\tii \nlibze1\t1.20.2-1\tii \n");
    assert_eq!(dpkg["intel-opencl-icd"], "25.05.32567-1");
    assert_eq!(packages("mesa 1:26.0.1-1\nbroken\n").len(), 1);
    assert_eq!(
        steady("0000:00:02.0: built in 46 ms, native binary 4.7 KiB, kernel created"),
        "0000:00:02.0: built in # ms, native binary # KiB, kernel created"
    );
    assert_eq!(steady("gt0: idle: idle 90%, 0 MHz"), "gt0: idle: idle # # MHz");
    assert_eq!(steady("DRM master Hyprland (pid 1486)"), "DRM master Hyprland (pid #");
    assert_eq!(steady("session 2817: tty, active, remote"), "session # tty, active, remote");
    assert_eq!(steady("1 devices on 1 drivers"), "1 devices on 1 drivers");
    let (removed, added) = line_changes(&["a", "b", "b", "c"], &["b", "c", "d"]);
    assert_eq!((removed, added), (vec!["a", "b"], vec!["d"]));
}

#[test]
fn every_section_reports_what_changed_and_nothing_else() {
    let a = contents(&[
        (
            "manifest.json",
            &manifest("0.3.0", &[("kernel/xe-parameters/", "collected"), ("system/iomem", "skipped")]),
        ),
        ("system/uname.txt", "nodename: one\nrelease: 6.8.0\nmachine: x86_64\n"),
        ("system/cmdline", "quiet i915.enable_guc=3 root=UUID=<uuid>\n"),
        ("kernel/xe-parameters/guc_log_level", "0\n"),
        ("kernel/xe-parameters/wedged_mode", "1\n"),
        ("packages/dpkg.txt", "intel-opencl-icd\t24.35\tii \nold-tool\t1\tii \nsame\t2\tii \n"),
        ("system/env.txt", "ZE_AFFINITY_MASK=0\n"),
        (
            "results.txt",
            "Check results.\n\ntools/level-zero-build.txt\n  0000:03:00.0: built in 46 ms, native binary 4.7 KiB, kernel created\n\ntimeline.txt\n  3 events, no GPU error\n",
        ),
    ]);
    let b = contents(&[
        (
            "manifest.json",
            &manifest("0.4.0", &[("kernel/xe-parameters/", "collected"), ("system/iomem", "collected")]),
        ),
        ("system/uname.txt", "nodename: two\nrelease: 6.11.0\nmachine: x86_64\n"),
        ("system/cmdline", "quiet xe.force_probe=e20b root=UUID=<uuid>\n"),
        ("kernel/xe-parameters/guc_log_level", "3\n"),
        ("kernel/xe-parameters/wedged_mode", "1\n"),
        ("packages/dpkg.txt", "intel-opencl-icd\t25.05\tii \nsame\t2\tii \nnew-tool\t3\tii \n"),
        ("system/env.txt", "ZE_AFFINITY_MASK=0\n"),
        ("system/igsc.txt", "fw version 101.6\n"),
        (
            "results.txt",
            "Check results.\n\ntools/level-zero-build.txt\n  0000:03:00.0: zeModuleCreate returned 0x70000004\n\ntimeline.txt\n  9 events, no GPU error\n",
        ),
    ]);
    let text = compare(&a, &b, "a.zip", "b.zip");
    let expected = "\
== bundle ==
  xe-bug-report: 0.3.0 -> 0.4.0

== kernel ==
system/uname.txt
  release: 6.8.0 -> 6.11.0
system/cmdline
  - i915.enable_guc=3
  + xe.force_probe=e20b

== module parameters ==
kernel/xe-parameters/
  xe.guc_log_level: 0 -> 3

== firmware ==
system/igsc.txt: only in b

== packages ==
packages/dpkg.txt
  intel-opencl-icd: 24.35 -> 25.05
  - old-tool: 1
  + new-tool: 3

== check results ==
results.txt
  tools/level-zero-build.txt
    - 0000:03:00.0: built in 46 ms, native binary 4.7 KiB, kernel created
    + 0000:03:00.0: zeModuleCreate returned 0x70000004

== sources ==
  system/iomem: skipped -> collected
";
    assert!(text.ends_with(expected), "{text}");
    assert!(text.contains("  a: a.zip (created 2026-12-13T18:00:00Z)\n"), "{text}");
    assert!(compare(&a, &a, "a.zip", "a.zip").ends_with("\nNo differences in the compared entries.\n"));
}

#[test]
fn a_partial_parameter_tree_compares_only_shared_files_and_directories_group() {
    let a = contents(&[
        (
            "manifest.json",
            &manifest("0.4.0", &[("kernel/xe-parameters/", "truncated"), ("devices/d/debugfs/", "skipped")]),
        ),
        ("kernel/xe-parameters/guc_log_level", "0\n"),
    ]);
    let b = contents(&[
        (
            "manifest.json",
            &manifest(
                "0.4.0",
                &[
                    ("kernel/xe-parameters/", "collected"),
                    ("devices/d/debugfs/name", "collected"),
                    ("devices/d/debugfs/info", "collected"),
                ],
            ),
        ),
        ("kernel/xe-parameters/guc_log_level", "3\n"),
        ("kernel/xe-parameters/wedged_mode", "1\n"),
    ]);
    let text = compare(&a, &b, "a.zip", "b.zip");
    assert!(
        text.contains(
            "kernel/xe-parameters/\n  xe.guc_log_level: 0 -> 3\n  (only the files both bundles have are compared; \
             a: 37 of 38 files denied)\n"
        ),
        "{text}"
    );
    assert!(!text.contains("wedged_mode"), "{text}");
    assert!(text.contains("  devices/d/debugfs/: skipped -> 2 collected\n"), "{text}");
    assert!(text.contains("  kernel/xe-parameters/: truncated -> collected\n"), "{text}");
}

#[test]
fn bundles_load_from_zip_files_with_only_the_compared_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.zip");
    let mut zip = ZipWriter::create(&path).unwrap();
    zip.add("system/uname.txt", b"release: 7.3.5\n", SystemTime::now()).unwrap();
    zip.add("kernel/kmsg.txt", b"not compared\n", SystemTime::now()).unwrap();
    zip.add("kernel/xe-parameters/guc_log_level", b"1\n", SystemTime::now()).unwrap();
    zip.add("manifest.json", manifest("0.4.0", &[]).as_bytes(), SystemTime::now()).unwrap();
    zip.finish().unwrap();
    let loaded = load(&path).unwrap();
    assert_eq!(loaded.names.len(), 4);
    assert_eq!(
        loaded.files.keys().map(String::as_str).collect::<Vec<_>>(),
        ["kernel/xe-parameters/guc_log_level", "manifest.json", "system/uname.txt"]
    );
    assert!(diff_paths(&path, &path).unwrap().ends_with("No differences in the compared entries.\n"));

    let other = dir.path().join("other.zip");
    let mut zip = ZipWriter::create(&other).unwrap();
    zip.add("readme.txt", b"hello\n", SystemTime::now()).unwrap();
    zip.finish().unwrap();
    assert!(load(&other).unwrap_err().ends_with("not an xe-bug-report bundle (no manifest.json)"));
}
