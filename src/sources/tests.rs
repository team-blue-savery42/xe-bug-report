// SPDX-License-Identifier: MIT
//! Invariants of the source table and the golden `--list --full` comparison.
#![allow(clippy::unwrap_used, clippy::expect_used)]
// The rows are the Linux table; the Windows table is tested by its own module.
#![cfg(target_os = "linux")]

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::*;
use crate::bundle::source::{
    Content, DEFAULT_TIMEOUT, Keep, ReadOutcome, ReadResult, Reader, Spec, Status, Touch,
};

const PATH_A: &str = "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:02:01.0/0000:03:00.0";
const PATH_B: &str = "/sys/devices/pci0000:80/0000:80:01.0/0000:84:00.0";
const ADDR_A: PciAddress = PciAddress { domain: 0, bus: 0x03, device: 0, function: 0 };
const ADDR_B: PciAddress = PciAddress { domain: 0, bus: 0x84, device: 0, function: 0 };

/// Options for two fake devices: 0000:03:00.0 behind three bridges and 0000:84:00.0 behind one.
fn options(profile: Profile, samples: u32) -> SourceOptions {
    SourceOptions {
        profile,
        samples,
        devices: vec![
            GpuDevice { bdf: ADDR_A, os_path: PATH_A.to_owned() },
            GpuDevice { bdf: ADDR_B, os_path: PATH_B.to_owned() },
        ],
        ..SourceOptions::default()
    }
}

/// A Debian host with none of the optional tools.
const DEBIAN: Tools = Tools {
    dpkg: true,
    apt_cache: true,
    rpm: false,
    dnf: false,
    pacman: false,
    igsc: false,
    unitrace: false,
    selinux: false,
    wsl: false,
    iclg: false,
    ipmitool: false,
    vulkaninfo: false,
    eglinfo: false,
    sycl_ls: false,
    intel_gpu_top: false,
    icpx: false,
    coredumpctl: false,
    vpl_inspect: false,
};
const WITH_ICLG: Tools = Tools { rpm: true, iclg: true, ..DEBIAN };
/// Every tool the table knows: the golden table lists every row this makes possible.
const ALL_TOOLS: Tools = Tools {
    dpkg: true,
    apt_cache: true,
    rpm: true,
    dnf: true,
    pacman: true,
    igsc: true,
    unitrace: true,
    selinux: true,
    wsl: true,
    iclg: true,
    ipmitool: true,
    vulkaninfo: true,
    eglinfo: true,
    sycl_ls: true,
    intel_gpu_top: true,
    icpx: true,
    coredumpctl: true,
    vpl_inspect: true,
};

fn table(options: &SourceOptions) -> Vec<Source> {
    sources_with(options, &DEBIAN)
}

fn paths(sources: &[Source]) -> Vec<String> {
    sources.iter().map(|s| s.rel_path.clone()).collect()
}

fn find<'a>(sources: &'a [Source], rel_path: &str) -> &'a Source {
    sources.iter().find(|s| s.rel_path == rel_path).unwrap_or_else(|| panic!("no source {rel_path}"))
}

fn has(sources: &[Source], rel_path: &str) -> bool {
    sources.iter().any(|s| s.rel_path == rel_path)
}

fn xpu_args(source: &Source) -> &[String] {
    match &source.spec {
        Spec::XpuSmi { args } => args,
        other => panic!("{} is not an xpu-smi source: {other:?}", source.rel_path),
    }
}

#[test]
fn table_invariants_hold_for_every_profile() {
    for profile in [Profile::Minimal, Profile::Default, Profile::Full] {
        for tools in [DEBIAN, WITH_ICLG, ALL_TOOLS, Tools::default()] {
            let sources = sources_with(&options(profile, 5), &tools);
            assert!(!sources.is_empty());
            let mut seen = HashSet::new();
            for source in &sources {
                let p = &source.rel_path;
                assert!(!p.is_empty() && !p.starts_with('/'), "{p}");
                assert!(!p.contains(':'), "{p}");
                assert!(!p.contains('\\') && !p.contains("//"), "{p}");
                assert!(p.split('/').all(|s| s != ".." && s != "."), "{p}");
                assert!(p.bytes().all(|b| b >= 0x20), "{p}");
                assert!(!source.why.is_empty(), "{p}");
                assert!(seen.insert(p.clone()), "duplicate {p}");
                assert!(source.profile <= profile, "{p}");
                assert!(!source.group.is_empty(), "{p}");
                assert!(source.timeout > Duration::ZERO, "{p}");
                // The collector gives each read of a file or tree its own limit, not the row's.
                if matches!(source.spec, Spec::File { .. } | Spec::Tree { .. }) {
                    assert_eq!(source.timeout, DEFAULT_TIMEOUT, "{p}: a timeout here has no effect");
                }
                assert!(source.max_bytes.get() > 0, "{p}");
            }
        }
    }
}

#[test]
fn profiles_nest() {
    let minimal = paths(&table(&options(Profile::Minimal, 5)));
    let default = paths(&table(&options(Profile::Default, 5)));
    let full = paths(&table(&options(Profile::Full, 5)));
    for p in &minimal {
        assert!(default.contains(p), "{p}");
    }
    for p in &default {
        assert!(full.contains(p), "{p}");
    }
    assert!(minimal.len() < default.len());
    assert!(default.len() < full.len());
    assert!(full.iter().any(|p| p == "tools/clinfo.txt"));
    assert!(!default.iter().any(|p| p == "tools/clinfo.txt"));
    assert!(minimal.iter().any(|p| p == "kernel/kmsg.txt"));
    assert!(!minimal.iter().any(|p| p == "kernel/kmsg-prev-boot.txt"));
    assert!(default.iter().any(|p| p == "kernel/kmsg-prev-boot.txt"));
    // Order is the table order whatever the profile: the filtered list is a subsequence.
    let mut rest = full.iter();
    assert!(default.iter().all(|p| rest.any(|q| q == p)));
}

/// The path a File or Tree source names.
fn named_path(spec: &Spec) -> Option<&Path> {
    match spec {
        Spec::File { path } => Some(path),
        Spec::Tree { root, .. } => Some(root),
        _ => None,
    }
}

#[test]
fn a_gate_is_present_where_a_root_only_path_is_named() {
    let sources = table(&options(Profile::Full, 5));
    for source in &sources {
        if let Some(path) = named_path(&source.spec) {
            let path = path.to_string_lossy();
            // debugfs is never named by a file or tree row: its allowlist lives in a builtin.
            assert!(!path.starts_with("/sys/kernel/debug"), "{}", source.rel_path);
            if path.starts_with("/sys/class/dmi/id")
                || path.starts_with("/sys/module/xe/parameters")
                || path.starts_with("/sys/module/drm/parameters")
            {
                assert_eq!(source.gate, Gate::Root, "{}", source.rel_path);
            }
            if path.starts_with("/var/log/syslog") {
                assert_eq!(source.gate, Gate::KernelLog, "{}", source.rel_path);
            }
        }
        if source.rel_path.contains("/debugfs/") || source.rel_path.starts_with("dumps/") {
            assert_eq!(source.gate, Gate::Root, "{}", source.rel_path);
        }
        if source.rel_path.starts_with("kernel/kmsg") {
            assert_eq!(source.gate, Gate::KernelLog, "{}", source.rel_path);
        }
        if let Spec::Command { argv } = &source.spec
            && argv.first().is_some_and(|a| a == "lspci")
            && argv.iter().any(|a| a.starts_with("-vvv") || a == "-xxxx")
        {
            assert_eq!(source.gate, Gate::SysAdmin, "{}", source.rel_path);
        }
    }
    assert_eq!(find(&sources, "system/dmi-serials/").gate, Gate::Root);
    assert!(find(&sources, "system/dmi-serials/").identifying);
    assert_eq!(find(&sources, "kernel/xe-parameters/").gate, Gate::Root);
    assert_eq!(find(&sources, "kernel/drm-debug.txt").gate, Gate::Root);
    assert_eq!(find(&sources, "system/syslog").gate, Gate::KernelLog);
    assert_eq!(find(&sources, "devices/0000-03-00.0/sysfs/").gate, Gate::Root);
    assert_eq!(find(&sources, "devices/0000-03-00.0/ras-counters.json").gate, Gate::Root);
    assert_eq!(find(&sources, "tools/clinfo.txt").gate, Gate::DeviceAccess);
    assert_eq!(find(&sources, "system/uname.txt").gate, Gate::None);
}

#[test]
fn no_source_runs_a_shell_and_files_are_on_the_allowlist() {
    let sources = table(&options(Profile::Full, 5));
    for source in &sources {
        match &source.spec {
            Spec::File { path } => {
                let p = path.to_string_lossy();
                assert!(
                    ["/proc/", "/etc/os-release", "/var/log/", "/sys/module/drm/parameters/"]
                        .iter()
                        .any(|prefix| p.starts_with(prefix)),
                    "{} reads {p}",
                    source.rel_path
                );
            }
            Spec::Tree { root, .. } => {
                let r = root.to_string_lossy();
                assert!(
                    r == PATH_A
                        || r == PATH_B
                        || r == "/sys/class/dmi/id"
                        || r == "/sys/module/xe/parameters",
                    "{} walks {r}",
                    source.rel_path
                );
            }
            Spec::Command { argv } => {
                assert!(!argv.is_empty());
                assert!(!matches!(argv[0].as_str(), "sh" | "bash" | "dash" | "zsh"), "{argv:?}");
                assert!(!argv.iter().any(|a| a == "-c"), "{argv:?}");
            }
            Spec::XpuSmi { .. } | Spec::Builtin(_) => {}
        }
    }
}

#[test]
fn device_sources_carry_the_device_group_and_directory() {
    let o = options(Profile::Full, 5);
    let sources = table(&o);
    for device in &o.devices {
        let dir = device.bdf.to_string().replace(':', "-");
        let group = format!("device:{}", device.bdf);
        for prefix in [
            format!("devices/{dir}/"),
            format!("dumps/{dir}/"),
            format!("xpu-smi/{dir}/"),
            format!("pci/{dir}/"),
        ] {
            let mine: Vec<&Source> = sources.iter().filter(|s| s.rel_path.starts_with(&prefix)).collect();
            assert!(!mine.is_empty(), "{prefix}");
            for source in mine {
                // The PMT crash logs are read by intel_vsec, not the GPU driver.
                let expected = if source.rel_path.contains("/pmt-") {
                    format!("{group}:pmt")
                } else if source.rel_path == format!("dumps/{dir}/") {
                    // Saved buffers: I/O errors of the device must not skip them.
                    format!("{group}:dumps")
                } else {
                    group.clone()
                };
                assert_eq!(source.group, expected, "{}", source.rel_path);
            }
        }
    }
    for source in &sources {
        // The scan of other processes has a group of its own: a stuck read must not stop the host sources.
        if ["system/drm-clients.txt", "system/display-session.txt", "system/gpu-activity.txt"]
            .contains(&source.rel_path.as_str())
        {
            assert_eq!(source.group, "drm-clients");
        } else if source.rel_path == "system/umd-config.txt" {
            // It reads files in the home and working directories, which can stall.
            assert_eq!(source.group, "user-files");
        } else if source.rel_path.starts_with("system/") || source.rel_path.starts_with("kernel/") {
            assert_eq!(source.group, "host", "{}", source.rel_path);
        }
    }
}

#[test]
fn the_power_state_is_recorded_before_anything_that_can_wake_the_gpu() {
    let order = paths(&sources_with(&options(Profile::Full, 5), &ALL_TOOLS));
    let at = |p: &str| order.iter().position(|q| q == p).unwrap_or_else(|| panic!("no {p}"));
    let last_power = at("devices/0000-84-00.0/power.txt");
    assert!(at("devices/0000-03-00.0/power.txt") < last_power);
    // Everything that reads a device attribute, config space, a process's usage statistics or the
    // GPU's management engine comes after every power snapshot.
    for later in [
        "devices/0000-03-00.0/sysfs/",
        "devices/0000-03-00.0/debugfs/",
        "system/platform-devices.txt",
        "system/drm-clients.txt",
        "pci/lspci-nn.txt",
        "pci/0000-03-00.0/link-chain.txt",
        "pci/0000-03-00.0/lspci-xxxx.txt",
        "tools/vainfo.txt",
        "xpu-smi/0000-03-00.0/stats.json",
        "xpu-smi/0000-03-00.0/samples.csv",
    ] {
        assert!(last_power < at(later), "{later} comes before a power snapshot");
    }
    // Only host files that never reach the GPU come before the snapshots.
    for path in &order[..last_power] {
        assert!(
            path.starts_with("system/")
                || path.starts_with("kernel/")
                || path == "xpu-smi/version.txt"
                || path.contains("/power.txt"),
            "{path} is read before the power state"
        );
    }
}

#[test]
fn samples_follow_the_samples_option() {
    let none = table(&options(Profile::Full, 0));
    assert!(!has(&none, "xpu-smi/0000-03-00.0/samples.csv"));
    assert!(!has(&none, "xpu-smi/0000-84-00.0/samples.csv"));
    assert!(has(&none, "xpu-smi/0000-03-00.0/stats.json"));

    let seven = table(&options(Profile::Default, 7));
    let samples = find(&seven, "xpu-smi/0000-03-00.0/samples.csv");
    assert_eq!(samples.timeout, Duration::from_secs(27));
    let args = xpu_args(samples);
    assert_eq!(args.last().unwrap(), "7");
    assert_eq!(args.first().unwrap(), "dump");
    assert_eq!(
        args,
        [
            "dump",
            "-d",
            "0000:03:00.0",
            "--metrics",
            "POWER,TEMPERATURE,CLOCK,UTILIZATION,MEMORY",
            "--interval",
            "1",
            "--number",
            "7"
        ]
    );
    assert!(!has(&table(&options(Profile::Minimal, 5)), "xpu-smi/0000-03-00.0/samples.csv"));
}

#[test]
fn the_windows_views_have_their_own_shape() {
    // Windows: per device discovery, stats, config, RAS counters, samples (inside the device group);
    // no health, process list, RAS log or crash log.
    let o = options(Profile::Full, 5);
    let windows = views_for(&o, &WITH_ICLG, false);
    assert_eq!(
        paths(&windows),
        [
            "xpu-smi/discovery.json",
            "xpu-smi/topology.txt",
            "xpu-smi/0000-03-00.0/discovery.json",
            "xpu-smi/0000-03-00.0/stats.json",
            "xpu-smi/0000-03-00.0/config.txt",
            "xpu-smi/0000-03-00.0/ras-counters.csv",
            "xpu-smi/0000-03-00.0/samples.csv",
            "xpu-smi/0000-84-00.0/discovery.json",
            "xpu-smi/0000-84-00.0/stats.json",
            "xpu-smi/0000-84-00.0/config.txt",
            "xpu-smi/0000-84-00.0/ras-counters.csv",
            "xpu-smi/0000-84-00.0/samples.csv",
        ]
    );
    assert_eq!(find(&windows, "xpu-smi/discovery.json").why, "xpu-smi device discovery");
    assert_eq!(
        find(&windows, "xpu-smi/0000-03-00.0/samples.csv").why,
        "xpu-smi metric samples, one second apart"
    );
    assert_eq!(find(&windows, "xpu-smi/0000-03-00.0/samples.csv").timeout, Duration::from_secs(25));
    // No samples requested: none of the sample rows.
    let none = views_for(&options(Profile::Full, 0), &DEBIAN, false);
    assert!(!none.iter().any(|s| s.rel_path.ends_with("samples.csv")));
    // The Linux shape keeps health, the process list, the RAS log and the crash log.
    let linux = views_for(&o, &WITH_ICLG, true);
    for p in [
        "xpu-smi/0000-03-00.0/health.json",
        "xpu-smi/0000-03-00.0/ps.json",
        "xpu-smi/raslog/",
        "xpu-smi/0000-03-00.0/crashlog/",
    ] {
        assert!(has(&linux, p), "{p}");
    }
    assert!(!has(&windows, "xpu-smi/0000-03-00.0/ps.json"));
    assert_eq!(xpu_args(find(&linux, "xpu-smi/0000-03-00.0/ps.json")), ["ps", "-d", "0000:03:00.0", "-j"]);
}

#[test]
fn xpu_smi_rows_exist_without_an_xpu_smi_and_map_the_self_invocations() {
    // SourceOptions::xpu_smi is None here: the rows are still emitted, the collector skips them.
    let o = options(Profile::Full, 5);
    assert!(o.xpu_smi.is_none());
    let sources = table(&o);
    let version = find(&sources, "xpu-smi/version.txt");
    assert_eq!(version.why, "build provenance and the Level Zero loader in use");
    assert_eq!(xpu_args(version), ["-v"]);
    assert_eq!(version.profile, Profile::Minimal);
    assert_eq!(version.gate, Gate::None);
    assert_eq!(sources[0].rel_path, "xpu-smi/version.txt", "the version row is first");

    assert_eq!(xpu_args(find(&sources, "xpu-smi/discovery.json")), ["discovery", "-j"]);
    assert_eq!(xpu_args(find(&sources, "xpu-smi/topology.txt")), ["topology", "-m"]);
    let dev = "xpu-smi/0000-03-00.0/";
    assert_eq!(
        xpu_args(find(&sources, &format!("{dev}discovery.json"))),
        ["discovery", "-d", "0000:03:00.0", "-j"]
    );
    // The detailed discovery needs root for the DMI tables; the message it prints without them is
    // what marks the file as partial.
    let detailed = find(&sources, &format!("{dev}discovery.json"));
    assert_eq!(detailed.gate, Gate::Root);
    assert_eq!(detailed.denied_marker.as_deref(), Some("Cannot access DMI tables"));
    assert_eq!(xpu_args(find(&sources, &format!("{dev}stats.json"))), ["stats", "-d", "0000:03:00.0", "-j"]);
    assert_eq!(xpu_args(find(&sources, &format!("{dev}config.txt"))), ["config", "-d", "0000:03:00.0"]);
    assert_eq!(
        xpu_args(find(&sources, &format!("{dev}health.json"))),
        ["health", "-d", "0000:03:00.0", "-j"]
    );
    assert_eq!(xpu_args(find(&sources, "xpu-smi/raslog/")), ["raslog", "-f", "{outdir}/raslog.cper", "-j"]);
    for p in ["xpu-smi/discovery.json", "xpu-smi/topology.txt", "xpu-smi/raslog/"] {
        let source = find(&sources, p);
        assert_eq!(source.gate, Gate::DeviceAccess, "{p}");
        assert_eq!(source.timeout, Duration::from_secs(30), "{p}");
        #[cfg(target_os = "linux")]
        assert!(source.available.is_some(), "{p}");
    }
    // The views follow the platform rows, which come between the version row and them; only the
    // rows that must run after them (attachments, probe, kernel messages) come later.
    let first_view = sources.iter().position(|s| s.rel_path == "xpu-smi/discovery.json").unwrap();
    assert!(sources[1..first_view].iter().all(|s| !s.rel_path.starts_with("xpu-smi/")));
    let views = sources[first_view..].iter().take_while(|s| s.rel_path.starts_with("xpu-smi/")).count();
    assert!(sources[first_view + views..].iter().all(|s| !s.rel_path.starts_with("xpu-smi/")));
}

#[test]
fn common_sources_hold_the_version_row_and_the_views() {
    let common = common_sources(&options(Profile::Full, 5));
    assert_eq!(common[0].rel_path, "xpu-smi/version.txt");
    assert!(common.iter().all(|s| s.rel_path.starts_with("xpu-smi/")));
    assert!(has(&common, "xpu-smi/0000-84-00.0/ras-counters.csv"));
}

#[test]
fn ras_counter_sources() {
    let sources = table(&options(Profile::Full, 5));
    for (dir, bdf) in [("0000-03-00.0", "0000:03:00.0"), ("0000-84-00.0", "0000:84:00.0")] {
        let drm = find(&sources, &format!("devices/{dir}/ras-counters.json"));
        assert_eq!(drm.profile, Profile::Minimal);
        assert_eq!(drm.gate, Gate::Root);
        assert_eq!(drm.group, format!("device:{bdf}"));
        assert_eq!(drm.timeout, Duration::from_secs(10));
        assert!(matches!(drm.spec, Spec::Builtin(_)));

        let csv = find(&sources, &format!("xpu-smi/{dir}/ras-counters.csv"));
        assert_eq!(csv.profile, Profile::Default);
        assert_eq!(csv.gate, Gate::DeviceAccess);
        assert_eq!(csv.group, format!("device:{bdf}"));
        assert_eq!(csv.timeout, Duration::from_secs(30));
        assert_eq!(csv.unsupported_marker, ["No valid metrics matched"]);
        let args = xpu_args(csv);
        assert_eq!(args.len(), 3);
        assert!(args[0].starts_with("--query-gpu="));
        assert!(args[0].contains("ras.reset"));
        assert!(args[0].contains("ecc.errors.aggregate.total"));
        assert_eq!(args[1], format!("--id={bdf}"));
        assert_eq!(args[2], "--format=csv");
    }
    assert!(!has(&table(&options(Profile::Minimal, 5)), "xpu-smi/0000-03-00.0/ras-counters.csv"));
    assert!(has(&table(&options(Profile::Minimal, 5)), "devices/0000-03-00.0/ras-counters.json"));
    assert!(has(&table(&options(Profile::Default, 5)), "xpu-smi/0000-03-00.0/ras-counters.csv"));
}

#[test]
fn ras_query_fields_are_unique_ras_and_ecc_error_names() {
    assert!(!RAS_QUERY_FIELDS.is_empty());
    let mut seen = HashSet::new();
    for field in RAS_QUERY_FIELDS {
        assert!(field.starts_with("ras.") || field.starts_with("ecc.errors."), "{field}");
        assert!(!field.contains(','), "{field}");
        assert!(seen.insert(*field), "{field}");
    }
    let args = ras_counters_args(&ADDR_A);
    assert_eq!(
        args,
        [
            format!("--query-gpu={}", RAS_QUERY_FIELDS.join(",")),
            "--id=0000:03:00.0".to_owned(),
            "--format=csv".to_owned()
        ]
    );
}

#[test]
fn the_crash_log_source_exists_only_where_iclg_does() {
    // A missing tool is "not installed", never "needs root".
    let o = options(Profile::Full, 5);
    assert!(!has(&sources_with(&o, &DEBIAN), "xpu-smi/0000-03-00.0/crashlog/"));
    let sources = sources_with(&o, &WITH_ICLG);
    let crashlog = find(&sources, "xpu-smi/0000-03-00.0/crashlog/");
    if cfg!(target_os = "linux") {
        assert_eq!(crashlog.gate, Gate::Root);
        assert_eq!(crashlog.timeout, Duration::from_secs(60));
        assert_eq!(crashlog.profile, Profile::Default);
        assert!(xpu_args(crashlog).iter().any(|a| a == "--decode"));
        assert_eq!(
            xpu_args(crashlog),
            ["crashlog", "--extract", "-d", "0000:03:00.0", "--output", "{outdir}", "--decode"]
        );
        // The crash log row sits between the RAS log and the samples.
        let order = paths(&sources);
        let at = |p: &str| order.iter().position(|q| q == p).unwrap();
        assert!(at("xpu-smi/raslog/") < at("xpu-smi/0000-03-00.0/crashlog/"));
        assert!(at("xpu-smi/0000-03-00.0/crashlog/") < at("xpu-smi/0000-03-00.0/samples.csv"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_bmc_rows_exist_only_where_ipmitool_does() {
    let o = options(Profile::Full, 5);
    let bmc = ["info", "clock", "sel", "sensors", "fru"].map(|n| format!("system/bmc-{n}.txt"));
    let without = sources_with(&o, &DEBIAN);
    assert!(bmc.iter().all(|p| !has(&without, p)));
    let with = sources_with(&o, &ALL_TOOLS);
    let argv = |p: &str| match &find(&with, p).spec {
        Spec::Command { argv } => argv.join(" "),
        other => panic!("not a command: {other:?}"),
    };
    assert_eq!(argv("system/bmc-info.txt"), "ipmitool mc info");
    assert_eq!(argv("system/bmc-clock.txt"), "ipmitool sel time get");
    assert_eq!(argv("system/bmc-sel.txt"), "ipmitool sel elist");
    assert_eq!(argv("system/bmc-sensors.txt"), "ipmitool sdr elist");
    assert_eq!(argv("system/bmc-fru.txt"), "ipmitool fru print");
    let seconds = [20, 10, 120, 60, 60];
    for (path, seconds) in bmc.iter().zip(seconds) {
        let source = find(&with, path);
        assert_eq!(source.gate, Gate::Root, "{path}");
        assert_eq!(source.profile, Profile::Default, "{path}");
        assert_eq!(source.group, "bmc", "{path}");
        assert_eq!(source.touch, Touch::None, "{path}");
        assert_eq!(source.timeout, Duration::from_secs(seconds), "{path}");
        assert!(source.available.is_some(), "{path}");
        assert!(source.unavailable_reason.is_some(), "{path}");
        assert_eq!(source.denied_marker.as_deref(), Some("Could not open device"), "{path}");
    }
    let sel = find(&with, "system/bmc-sel.txt");
    assert_eq!(sel.max_bytes, Bytes::mib(1));
    assert_eq!(sel.keep, Keep::Tail);
    assert!(find(&with, "system/bmc-info.txt").max_bytes != Bytes::mib(1));
}

#[test]
fn package_sources_follow_the_installed_tools() {
    let o = options(Profile::Full, 5);
    let debian = sources_with(&o, &DEBIAN);
    assert!(has(&debian, "packages/dpkg.txt"));
    assert!(!has(&debian, "packages/rpm.txt") && !has(&debian, "packages/rpm-last.txt"));
    assert!(has(&debian, "packages/apt-origin.txt") && !has(&debian, "packages/dnf-origin.txt"));
    let redhat = sources_with(&o, &Tools { dpkg: false, apt_cache: false, rpm: true, dnf: true, ..DEBIAN });
    assert!(has(&redhat, "packages/dnf-origin.txt") && !has(&redhat, "packages/apt-origin.txt"));
    assert!(!has(&redhat, "packages/dpkg.txt"));
    assert!(has(&redhat, "packages/rpm.txt") && has(&redhat, "packages/rpm-last.txt"));
    assert!(!has(&debian, "packages/pacman.txt") && !has(&debian, "packages/pacman-log.txt"));
    let arch = sources_with(&o, &Tools { dpkg: false, apt_cache: false, pacman: true, ..DEBIAN });
    assert!(has(&arch, "packages/pacman.txt") && has(&arch, "packages/pacman-log.txt"));
    assert!(has(&arch, "packages/pacman-origin.txt"));
    assert!(!has(&arch, "packages/dpkg.txt"));
    let neither = sources_with(&o, &Tools::default());
    assert!(!neither.iter().any(|s| {
        s.rel_path.contains("dpkg.txt") || s.rel_path.contains("rpm") || s.rel_path.contains("pacman")
    }));
}

#[test]
fn bridge_lspci_sources_appear_from_the_default_profile() {
    let minimal = paths(&table(&options(Profile::Minimal, 5)));
    let default = paths(&table(&options(Profile::Default, 5)));
    assert!(minimal.contains(&"pci/0000-03-00.0/lspci-vvv-0000-03-00.0.txt".to_owned()));
    assert!(!minimal.contains(&"pci/0000-03-00.0/lspci-vvv-0000-02-01.0.txt".to_owned()));
    for p in [
        "pci/0000-03-00.0/lspci-vvv-0000-02-01.0.txt",
        "pci/0000-03-00.0/lspci-vvv-0000-01-00.0.txt",
        "pci/0000-03-00.0/lspci-vvv-0000-00-01.0.txt",
        "pci/0000-84-00.0/lspci-vvv-0000-80-01.0.txt",
    ] {
        assert!(default.contains(&p.to_owned()), "{p}");
    }
    let sources = table(&options(Profile::Default, 5));
    let denied = find(&sources, "pci/0000-03-00.0/lspci-vvv-0000-03-00.0.txt");
    assert_eq!(denied.denied_marker.as_deref(), Some("<access denied>"));
    #[cfg(target_os = "linux")]
    assert!(find(&sources, "pci/0000-03-00.0/lspci-xxxx.txt").available.is_some());
}

#[test]
fn no_devices_leaves_only_host_sources() {
    let o = SourceOptions { profile: Profile::Full, ..SourceOptions::default() };
    let sources = table(&o);
    for source in &sources {
        let p = &source.rel_path;
        assert!(!p.starts_with("devices/") && !p.starts_with("dumps/") && !p.starts_with("pci/0"), "{p}");
    }
    assert!(!has(&sources, "xpu-smi/raslog/"));
    assert!(has(&sources, "xpu-smi/discovery.json"));
}

#[test]
fn a_time_window_replaces_the_previous_boot_kernel_log() {
    let mut o = options(Profile::Full, 5);
    assert!(has(&table(&o), "kernel/kmsg-prev-boot.txt"));
    o.since = Some(Duration::from_secs(30 * 60));
    let sources = table(&o);
    assert!(!has(&sources, "kernel/kmsg-prev-boot.txt"));
    let kmsg = find(&sources, "kernel/kmsg.txt");
    assert_eq!(kmsg.gate, Gate::KernelLog);
    assert_eq!(kmsg.profile, Profile::Minimal);
    assert!(kmsg.why.contains("--since"));
    assert_eq!(kmsg.keep, Keep::Tail);
    assert_eq!(kmsg.timeout, Duration::from_secs(100)); // 60 s windowed journal + 40 s margin
}

#[test]
fn device_sysfs_patterns_are_verbatim_and_avoid_the_never_list() {
    let sources = table(&options(Profile::Minimal, 5));
    let sysfs = find(&sources, "devices/0000-03-00.0/sysfs/");
    let Spec::Tree { root, patterns } = &sysfs.spec else {
        panic!("sysfs is a tree");
    };
    assert_eq!(root, &PathBuf::from(PATH_A));
    for want in [
        "vendor",
        "lb_*",
        "tile*/gt*/freq0/throttle/*",
        "tile*/gt*/engines/*/*",
        "hwmon/hwmon*/*",
        "drm/renderD*/dev",
        "survivability_info/*",
    ] {
        assert!(patterns.iter().any(|p| p == want), "{want}");
    }
    for pattern in patterns {
        for never in ["config", "rom", "remove", "rescan", "reset", "driver_override"] {
            assert_ne!(pattern, never);
        }
        assert!(!pattern.starts_with("resource"), "{pattern}");
        assert_ne!(pattern, "*");
        assert!(!pattern.contains(".."), "{pattern}");
    }
}

#[test]
fn the_device_sysfs_patterns_collect_the_survivability_info() {
    let sources = table(&options(Profile::Minimal, 5));
    let Spec::Tree { patterns, .. } = &find(&sources, "devices/0000-03-00.0/sysfs/").spec else {
        panic!("sysfs is a tree");
    };
    let tmp = tempfile::tempdir().unwrap();
    let info = tmp.path().join("survivability_info");
    std::fs::create_dir(&info).unwrap();
    std::fs::write(info.join("fdo_mode"), "disabled\n").unwrap();
    std::fs::write(info.join("capability_info"), "0x1\n").unwrap();
    let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
    let tree = Source::tree("t/", tmp.path(), &patterns, Profile::Minimal, "test");
    let mut files = std::collections::BTreeMap::new();
    let mut sink = |name: &str, data: &[u8]| {
        files.insert(name.to_owned(), data.to_vec());
        Ok(())
    };
    crate::bundle::collect::collect(vec![tree].into(), &Default::default(), &mut sink, &mut || Ok(()))
        .unwrap();
    assert_eq!(files["t/survivability_info/fdo_mode"], b"disabled\n");
    assert!(files.contains_key("t/survivability_info/capability_info"));
}

#[test]
fn builtins_read_only_through_the_reader() {
    struct Fake(std::sync::Mutex<Vec<String>>);
    impl Reader for Fake {
        fn read(&self, path: &Path, _max: Bytes, _keep: Keep) -> ReadResult {
            let p = path.to_string_lossy().into_owned();
            self.0.lock().unwrap().push(p.clone());
            let read = |s: &str| ReadResult {
                outcome: ReadOutcome::Read,
                data: s.as_bytes().to_vec(),
                ..Default::default()
            };
            match p.as_str() {
                "/proc/sys/kernel/dmesg_restrict" => read("1\n"),
                "/sys/class/dmi/id/sys_vendor" => read("Acme\n"),
                "/proc/self/status" => read("Uid:\t1000\t1000\t1000\t1000\nCapEff:\t0000000000000000\n"),
                _ if p.starts_with("/sys/kernel/security") => {
                    ReadResult { outcome: ReadOutcome::Denied, ..Default::default() }
                }
                _ => ReadResult { outcome: ReadOutcome::Missing, ..Default::default() },
            }
        }
    }
    let sources = table(&options(Profile::Full, 5));
    let run = |rel: &str| {
        let fake = Fake(std::sync::Mutex::new(Vec::new()));
        let Spec::Builtin(f) = &find(&sources, rel).spec else {
            panic!("{rel} is not a builtin");
        };
        let out = f(&fake);
        let asked = fake.0.lock().unwrap().clone();
        (out, asked)
    };
    let (out, asked) = run("system/security.txt");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].rel_path, "system/security.txt");
    assert_eq!(out[0].status, Status::Collected);
    let text = String::from_utf8_lossy(&out[0].data).into_owned();
    assert!(text.contains("kernel.dmesg_restrict: 1\n"));
    assert!(text.contains("/sys/fs/selinux/enforce: (absent)\n"));
    assert!(text.contains("/sys/kernel/security/lockdown: (denied)\n"));
    // Nine settings, then the three UEFI variables where this host booted with UEFI.
    assert_eq!(asked.len(), if Path::new("/sys/firmware/efi").exists() { 12 } else { 9 });

    let (out, _) = run("system/dmi.txt");
    let text = String::from_utf8_lossy(&out[0].data).into_owned();
    assert!(text.contains("sys_vendor: Acme\n"));
    assert!(text.contains("bios_release: (absent)\n"));
    assert!(!text.contains("serial") && !text.contains("uuid"));

    let (out, _) = run("system/id.txt");
    let text = String::from_utf8_lossy(&out[0].data).into_owned();
    assert!(text.contains("CapEff: 0000000000000000\n"));
    assert!(text.starts_with("uid: "));

    // Every builtin of the table yields artifacts under its own path and touches only reader paths.
    for source in &sources {
        if let Spec::Builtin(f) = &source.spec {
            if source.rel_path.starts_with("kernel/kmsg")
                || source.rel_path.contains("ras-counters")
                || source.rel_path.contains("lspci-xxxx")
            {
                continue; // these run journalctl or lspci, or open a netlink socket
            }
            let fake = Fake(std::sync::Mutex::new(Vec::new()));
            for produced in f(&fake) {
                assert!(
                    produced.rel_path == source.rel_path
                        || produced.rel_path.starts_with(source.rel_path.trim_end_matches(|c| c != '/')),
                    "{} produced {}",
                    source.rel_path,
                    produced.rel_path
                );
            }
        }
    }
}

#[test]
fn live_gpus_identity_and_privilege() {
    let gpus = gpus_from_os();
    println!("gpus_from_os: {gpus:#?}");
    #[cfg(target_os = "linux")]
    for gpu in &gpus {
        assert!(gpu.os_path.starts_with("/sys/devices/"));
    }
    let identity = local_identity();
    let lookup_free = local_identity_without_lookups();
    println!("os_description: {}", os_description());
    println!("local_identity: {identity:?}");
    println!("local_identity_without_lookups: {lookup_free:?}");
    println!("current_privilege: {:?}", current_privilege());
    println!("find_xpu_smi: {:?}", find_xpu_smi(None));
    if let Some(path) = find_xpu_smi(None) {
        println!("xpu_smi_version({}): {:?}", path.display(), xpu_smi_version(&path));
    }
    #[cfg(target_os = "linux")]
    {
        assert!(!os_description().is_empty());
        assert!(identity.user_names.iter().all(|n| n != "root"));
    }
}

/// The rows of `tests/golden/linux-sources.txt`: `(profile, needs, path, why)`.
#[cfg(target_os = "linux")]
fn golden_rows() -> Vec<(String, String, String, String)> {
    let text = include_str!("../../tests/golden/linux-sources.txt");
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    let (needs, path, why) =
        (header.find("NEEDS").unwrap(), header.find("PATH").unwrap(), header.find("WHY").unwrap());
    lines
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            (
                l[..needs].trim().to_owned(),
                l[needs..path].trim().to_owned(),
                l[path..why].trim().to_owned(),
                l[why..].trim_end().to_owned(),
            )
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn the_expanded_table_equals_the_golden_list() {
    let o = SourceOptions {
        profile: Profile::Full,
        samples: 5,
        devices: vec![GpuDevice { bdf: ADDR_A, os_path: PATH_A.to_owned() }],
        pids: vec![4242],
        probe: true,
        nvm: true,
        attachments: vec![PathBuf::from("/tmp/kernel.spv")],
        trace: Some(crate::bundle::source::TraceRecording::default()),
        ..SourceOptions::default()
    };
    let sources = sources_with(&o, &ALL_TOOLS);
    let ours: Vec<(String, String, String, String)> = sources
        .iter()
        .map(|s| {
            let needs = if s.gate == Gate::None { "-" } else { s.gate.name() };
            (s.profile.name().to_owned(), needs.to_owned(), s.rel_path.clone(), s.why.to_owned())
        })
        .collect();
    let golden = golden_rows();
    for (i, (want, got)) in golden.iter().zip(&ours).enumerate() {
        assert_eq!(want, got, "row {} differs", i + 1);
    }
    assert_eq!(ours.len(), golden.len(), "row counts differ");
}

/// Runs the host-wide builtins against this machine and prints what they produce
/// (`cargo test live_builtins -- --nocapture`); asserts only that each yields something.
#[test]
fn live_builtins_print_this_host() {
    struct StdReader;
    impl Reader for StdReader {
        fn read(&self, path: &Path, max: Bytes, _keep: Keep) -> ReadResult {
            use std::io::Read;
            match std::fs::File::open(path) {
                Ok(file) => {
                    let mut data = Vec::new();
                    let _ = file.take(max.get()).read_to_end(&mut data);
                    ReadResult { outcome: ReadOutcome::Read, data, ..Default::default() }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    ReadResult { outcome: ReadOutcome::Missing, ..Default::default() }
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    ReadResult { outcome: ReadOutcome::Denied, ..Default::default() }
                }
                Err(e) => {
                    ReadResult { outcome: ReadOutcome::Failed, error: e.to_string(), ..Default::default() }
                }
            }
        }
    }
    let sources = table(&options(Profile::Full, 5));
    for rel in [
        "system/uname.txt",
        "system/id.txt",
        "system/container.txt",
        "system/security.txt",
        "system/dev-dri.txt",
        "devices/0000-03-00.0/links.txt",
        "devices/0000-03-00.0/debugfs/",
        "dumps/0000-03-00.0/",
        "dumps/0000-03-00.0/pmt-crashlog*.txt",
    ] {
        let Spec::Builtin(f) = &find(&sources, rel).spec else {
            panic!("{rel}");
        };
        for produced in f(&StdReader) {
            println!(
                "--- {} [{}] {}\n{}",
                produced.rel_path,
                produced.status.name(),
                produced.reason,
                String::from_utf8_lossy(&produced.data)
            );
        }
    }
}

#[test]
fn each_process_gets_a_guarded_directory_of_its_own() {
    let none = table(&options(Profile::Full, 5));
    assert!(!none.iter().any(|s| s.rel_path.starts_with("processes/")));
    let o = SourceOptions { pids: vec![42, 7], ..options(Profile::Minimal, 0) };
    let sources = table(&o);
    for (pid, other) in [(42, 7), (7, 42)] {
        let source = find(&sources, &format!("processes/{pid}/"));
        assert_eq!(source.gate, Gate::Root);
        assert_eq!(source.group, format!("process:{pid}"));
        assert_ne!(source.group, format!("process:{other}"));
        assert!(matches!(source.spec, Spec::Builtin(_)));
    }
    let order = paths(&sources);
    let at = |p: &str| order.iter().position(|q| q == p).unwrap();
    assert!(at("processes/42/") < at("processes/7/"));
}

/// What the device gate is told each row goes through, by path. A row of a device names that
/// device's own address.
fn expected_touch(path: &str) -> Touch {
    let own = [ADDR_A, ADDR_B].into_iter().find(|bdf| {
        ["devices", "dumps"].iter().any(|dir| path.starts_with(&format!("{dir}/{}/", bdf.dir_name())))
    });
    let any_gpu = ["tools/clinfo", "tools/vainfo", "tools/vpl-inspect", "tools/vulkaninfo", "tools/eglinfo"]
        .iter()
        .chain(&["tools/sycl-ls", "tools/intel_gpu_top", "tools/level-zero", "tools/opencl-build"])
        .any(|prefix| path.starts_with(prefix));
    let driver_row = ["sysfs/", "display.txt", "debugfs/", "guc-log/", "ras-counters.json"]
        .iter()
        .any(|tail| path.ends_with(tail))
        || path.contains("pmt-");
    if let Some(bdf) = own.filter(|_| driver_row) {
        Touch::Driver(bdf)
    } else if any_gpu
        || [
            "system/drm-clients.txt",
            "system/gpu-activity.txt",
            "system/platform-devices.txt",
            "devices/probe.txt",
        ]
        .contains(&path)
        || (path.starts_with("xpu-smi/") && path != "xpu-smi/version.txt")
    {
        Touch::AllGpus
    } else {
        Touch::None
    }
}

#[test]
fn the_rows_that_go_through_a_gpu_say_so() {
    let o = SourceOptions { probe: true, ..options(Profile::Full, 5) };
    let sources = sources_with(&o, &ALL_TOOLS);
    for source in &sources {
        assert_eq!(source.touch, expected_touch(&source.rel_path), "{}", source.rel_path);
    }
    // Both devices have driver rows, each tagged with its own address.
    for (dir, bdf) in [("0000-03-00.0", ADDR_A), ("0000-84-00.0", ADDR_B)] {
        assert_eq!(find(&sources, &format!("devices/{dir}/debugfs/")).touch, Touch::Driver(bdf));
        assert_eq!(find(&sources, &format!("devices/{dir}/ras-counters.json")).touch, Touch::Driver(bdf));
    }
    // The saved buffers, the PCI attributes and the management engine are read whatever the state.
    let sources = sources_with(&o, &ALL_TOOLS);
    for path in [
        "devices/0000-03-00.0/power.txt",
        "devices/0000-03-00.0/links.txt",
        "devices/0000-03-00.0/bars.txt",
        "devices/0000-03-00.0/iommu.txt",
        "dumps/0000-03-00.0/",
        "system/igsc.txt",
        "system/display-session.txt",
        "pci/lspci-nn.txt",
    ] {
        assert_eq!(find(&sources, path).touch, Touch::None, "{path}");
    }
}

#[test]
fn the_probe_runs_only_when_asked_after_every_source_that_only_reads() {
    assert!(!has(&table(&options(Profile::Full, 5)), "devices/probe.txt"));
    let o = SourceOptions {
        probe: true,
        attachments: vec![PathBuf::from("/tmp/kernel.spv")],
        ..options(Profile::Minimal, 0)
    };
    let sources = sources_with(&o, &ALL_TOOLS);
    let probe = find(&sources, "devices/probe.txt");
    assert_eq!(probe.gate, Gate::DeviceAccess);
    assert!(probe.available.is_some());
    assert!(probe.checkpoint, "the archive is flushed before the probe");
    assert_eq!(probe.group, "probe");
    assert!(probe.timeout > linux::liveness::CHILD_DEADLINE);
    let order = paths(&sources);
    let at = order.iter().position(|p| p == "devices/probe.txt").unwrap();
    assert_eq!(order[at + 1..], [GPU_STATES_PATH, "kernel/kmsg-during.txt"]);
    assert!(order[..at].iter().any(|p| p.starts_with("xpu-smi/")));
    assert!(order[..at].iter().any(|p| p.starts_with("attachments/")));
}

#[test]
fn the_flash_copy_exists_only_when_asked_and_runs_before_the_probe() {
    for profile in [Profile::Minimal, Profile::Default, Profile::Full] {
        assert!(!table(&options(profile, 5)).iter().any(|s| s.rel_path.contains("/nvm")));
    }
    let o = SourceOptions { nvm: true, probe: true, ..options(Profile::Minimal, 0) };
    let sources = sources_with(&o, &ALL_TOOLS);
    let row = find(&sources, &format!("dumps/{}/nvm*", ADDR_A.dir_name()));
    assert_eq!((row.gate, row.profile), (Gate::Root, Profile::Minimal));
    assert_eq!(row.touch, Touch::Driver(ADDR_A));
    assert_eq!(row.content, Content::Binary);
    assert!(row.checkpoint, "the archive is flushed before the first copy");
    assert_eq!(row.group, format!("{}:nvm", device_group(&o.devices[0])));
    assert_eq!(row.max_bytes, linux::nvm::NVM_PART_MAX);
    assert_eq!(row.timeout, linux::nvm::TIMEOUT);
    assert!(row.timeout > linux::nvm::START_LIMIT);
    let order = paths(&sources);
    let at = order.iter().rposition(|p| p.ends_with("/nvm*")).unwrap();
    let probe = order.iter().position(|p| p == "devices/probe.txt").unwrap();
    assert_eq!(at + 1, probe, "after every source that only reads, with the probe last");
    // One row per GPU in every profile, `--full` included: the flag is what asks for it.
    for profile in [Profile::Minimal, Profile::Default, Profile::Full] {
        let o = SourceOptions { nvm: true, ..options(profile, 5) };
        assert_eq!(
            sources_with(&o, &ALL_TOOLS).iter().filter(|s| s.rel_path.ends_with("/nvm*")).count(),
            o.devices.len()
        );
    }
}

#[test]
fn the_flash_copy_follows_the_selected_gpu_only() {
    let mut o = SourceOptions { nvm: true, device_filter: true, ..options(Profile::Minimal, 0) };
    assert_eq!(o.devices.len(), 2);
    o.devices.truncate(1);
    let rows: Vec<String> =
        paths(&sources_with(&o, &ALL_TOOLS)).into_iter().filter(|p| p.contains("/nvm")).collect();
    assert_eq!(rows, [format!("dumps/{}/nvm*", ADDR_A.dir_name())]);
}

#[test]
fn the_kernel_messages_of_the_run_are_the_last_row() {
    for probe in [false, true] {
        let o = SourceOptions {
            probe,
            started_kmsg: Some(Duration::from_secs(90)),
            started_realtime: Some(Duration::from_secs(1_800_000_000)),
            ..options(Profile::Minimal, 0)
        };
        let sources = sources_with(&o, &ALL_TOOLS);
        let last = sources.last().unwrap();
        assert_eq!(last.rel_path, "kernel/kmsg-during.txt");
        assert_eq!(
            (last.gate, last.profile, last.group.as_str()),
            (Gate::KernelLog, Profile::Minimal, "host")
        );
        assert_eq!(last.timeout, linux::kmsg::source_timeout(None));
        assert!(last.timeout > linux::kmsg::JOURNAL_TIMEOUT);
    }
}

#[test]
fn gpu_crash_reports_need_coredumpctl_and_the_full_profile() {
    let with = Tools { coredumpctl: true, ..DEBIAN };
    assert!(has(&sources_with(&options(Profile::Full, 5), &with), "tools/coredump-*.txt"));
    assert!(!has(&sources_with(&options(Profile::Default, 5), &with), "tools/coredump-*.txt"));
    assert!(!has(&sources_with(&options(Profile::Full, 5), &DEBIAN), "tools/coredump-*.txt"));
}

#[test]
fn the_allocation_limits_are_a_filtered_default_clinfo_query() {
    let sources = table(&options(Profile::Default, 5));
    let limits = find(&sources, "tools/clinfo-limits.txt");
    assert_eq!(limits.gate, Gate::DeviceAccess);
    let Spec::Command { argv } = &limits.spec else { panic!("not a command") };
    assert_eq!(&argv[..2], ["clinfo", "--raw"]);
    for property in ["CL_DEVICE_NAME", "CL_DEVICE_MAX_MEM_ALLOC_SIZE", "CL_DEVICE_GLOBAL_MEM_SIZE"] {
        assert!(argv.iter().any(|a| a == property), "{property}");
        assert!(limits.keep_lines.iter().any(|l| l == property), "{property}");
    }
    // A clinfo without --prop prints its whole raw listing; the filter keeps only these lines.
    let raw = b"  CL_PLATFORM_NAME   Intel(R) OpenCL Graphics\n\
[INTEL/0]  CL_DEVICE_NAME   Intel(R) Arc(TM) Pro B70 Graphics\n\
[INTEL/0]  CL_DEVICE_GLOBAL_MEM_CACHE_SIZE   262144\n\
[INTEL/0]  CL_DEVICE_GLOBAL_MEM_SIZE   32530182144\n\
[INTEL/0]  CL_DEVICE_MAX_MEM_ALLOC_SIZE   32530182144\n\
ignoring unknown command-line parameter --prop\n";
    let kept = String::from_utf8(crate::bundle::collect::filter_lines(raw, &limits.keep_lines)).unwrap();
    assert_eq!(kept.lines().count(), 4, "{kept}");
    assert!(!kept.contains("CACHE") && !kept.contains("ignoring"), "{kept}");
}

#[test]
fn the_state_report_and_the_kernel_messages_of_the_run_are_the_last_rows() {
    let o = SourceOptions { attachments: vec![PathBuf::from("/tmp/x.spv")], ..options(Profile::Minimal, 0) };
    let sources = sources_with(&o, &ALL_TOOLS);
    let [.., attachment, states, during] = sources.as_slice() else { panic!("too few rows") };
    assert_eq!(states.rel_path, GPU_STATES_PATH);
    assert_eq!((states.profile, states.gate, states.touch), (Profile::Minimal, Gate::None, Touch::None));
    assert!(attachment.rel_path.starts_with("attachments/"));
    assert_eq!(during.rel_path, "kernel/kmsg-during.txt");
    assert_eq!(
        (during.gate, during.profile, during.group.as_str(), during.touch),
        (Gate::KernelLog, Profile::Minimal, "host", Touch::None)
    );
    assert_eq!(during.timeout, linux::kmsg::source_timeout(None));
    assert!(during.timeout > linux::kmsg::JOURNAL_TIMEOUT);
}

/// The row hands the start recorded in the options to what it runs: the ring stamp and the wall clock.
#[cfg(target_os = "linux")]
#[test]
fn the_kernel_messages_row_passes_the_recorded_start_through() {
    struct NoFiles;
    impl Reader for NoFiles {
        fn read(&self, _: &Path, _: crate::units::Bytes, _: Keep) -> ReadResult {
            ReadResult { outcome: ReadOutcome::Missing, ..ReadResult::default() }
        }
    }
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let start = (Some(Duration::from_secs(90)), Some(Duration::from_secs(1_800_000_000)));
    for (kmsg, realtime) in [start, (None, None)] {
        let o =
            SourceOptions { started_kmsg: kmsg, started_realtime: realtime, ..options(Profile::Minimal, 0) };
        let record = std::sync::Arc::clone(&seen);
        let row = linux::kmsg_during_row(&o, move |m, u| {
            record.lock().unwrap().push((m, u));
            Vec::new()
        });
        let Spec::Builtin(run) = &row.spec else { panic!("not a builtin") };
        drop(run(&NoFiles));
    }
    assert_eq!(*seen.lock().unwrap(), [start, (None, None)]);
}

#[test]
fn the_management_controller_files_are_read_per_device_on_linux_only() {
    let o = options(Profile::Full, 5);
    let linux = views_for(&o, &DEBIAN, true);
    let windows = views_for(&o, &DEBIAN, false);
    let rows = [
        ("amc-crash", "1", "Crash logs of the card's management controller."),
        ("amc-gpu-crash", "3", "GPU crash logs read through the management controller."),
        ("amc-telemetry", "4", "Bulk telemetry read through the management controller."),
        ("amc-trace", "2", "System trace log of the card's management controller."),
    ];
    let order = paths(&linux);
    for (dir, bdf) in [("0000-03-00.0", "0000:03:00.0"), ("0000-84-00.0", "0000:84:00.0")] {
        let mut last = order.iter().position(|p| *p == format!("xpu-smi/{dir}/ras-counters.csv")).unwrap();
        for (name, filetype, why) in rows {
            let path = format!("xpu-smi/{dir}/{name}/");
            let row = find(&linux, &path);
            let file = format!("{{outdir}}/{name}.bin");
            assert_eq!(
                xpu_args(row),
                ["amc", "--file", "-d", bdf, "--filetype", filetype, "--filename", &file]
            );
            assert_eq!(row.gate, Gate::Root);
            assert_eq!(row.profile, Profile::Default);
            assert_eq!(row.timeout, Duration::from_secs(120));
            assert_eq!(row.group, format!("device:{bdf}"));
            assert_eq!(row.content, crate::bundle::source::Content::Binary);
            assert_eq!(row.why, why);
            assert_eq!(row.unsupported_marker, [UNKNOWN_SUBCOMMAND_MARKER]);
            assert_eq!(row.no_device_marker, AMC_NO_DEVICE_MARKERS);
            assert!(!has(&windows, &path));
            // Crash logs first, the long trace last.
            let at = order.iter().position(|p| *p == path).unwrap();
            assert!(at > last, "{path}");
            last = at;
        }
    }
}
