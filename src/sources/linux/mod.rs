// SPDX-License-Identifier: MIT
//! The Linux source table and host facts.
//!
//! One table row is one [`Source`]. Rows follow the order of `tests/golden/linux-sources.txt`:
//! system, kernel, per-device, PCI, packages and tools. [`crate::sources`] appends the xpu-smi
//! views after this table, then the attachments, [`probe_source`], the report of the states and
//! [`kmsg_during_source`].

pub mod activity;
pub mod container;
pub mod coredump;
pub mod debugfs;
pub mod devcd_index;
pub mod display;
pub mod drm_clients;
pub mod drm_ras;
pub mod gate;
pub mod gpu_fds;
pub mod gpu_state;
pub mod gpus;
pub mod history;
pub mod identity;
pub mod igsc;
pub mod kmsg;
pub mod liveness;
pub mod numa;
pub mod nvm;
pub mod origin;
pub mod packages;
pub mod pci_config;
pub mod pcie;
pub mod platform;
pub mod pmt;
pub mod probes;
pub mod process;
pub mod rootfs;
pub mod runtime;
pub mod selinux;
pub mod session;
pub mod smbios;
pub mod state;
pub mod system;
pub mod text;
pub mod trace;
pub mod tracefs;
pub mod usermode;
pub mod wsl;

#[cfg(test)]
mod testkit;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::bundle::source::{Gate, Profile, Reader, Source, SourceOptions, Touch};
use crate::procio::find_in_path;
use crate::sources::{Tools, device_group, level_zero};
use crate::units::Bytes;

use self::kmsg::{Boot, kernel_log};
use self::pcie::{IOMMU_GROUPS_DIR, PCI_DEVICES_DIR};
use self::pmt::{PMT_CLASS_DIR, PmtKind, PmtPart, pmt_regions};
use self::text::{split_words, upstream_bridges};

/// Wall-clock limit of the user-mode tools (`clinfo`, `vainfo`, `vulkaninfo`, ...).
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);
/// The guard group of the user-mode tools. They open the render node and load the driver, so a
/// tool that hangs on a wedged GPU must cost the other tools, not the host sources.
const TOOL_GROUP: &str = "usermode";
/// The guard group of the sources that read files in the user's home and working directories.
const USER_FILES_GROUP: &str = "user-files";
/// The guard group of the scans for processes that hold the GPU open: the client list, the DRM
/// master lookup and the activity sample.
const CLIENTS_GROUP: &str = "drm-clients";
/// The guard group of the GPU firmware tool, which talks to the GPU's management engine.
const IGSC_GROUP: &str = "igsc";
/// The guard group of the baseboard management controller commands: a controller that does not
/// answer must not stall the host sources.
const BMC_GROUP: &str = "bmc";
/// What `ipmitool` prints when it cannot open the node, as a backstop for the access check.
const IPMI_OPEN_FAILURE: &str = "Could not open device";
/// Size cap of the controller's event log; the newest entries are kept.
const BMC_SEL_MAX: Bytes = Bytes::mib(1);
/// The guard group of the Level Zero liveness probe.
const PROBE_GROUP: &str = "probe";
/// Time a `--pid` source gets: up to a few hundred small reads of the process's `/proc` files.
const PROCESS_TIMEOUT: Duration = Duration::from_secs(30);
/// The root of sysfs.
const SYSFS: &str = "/sys";
/// Size cap of the host system log.
const SYSLOG_MAX: Bytes = Bytes::mib(8);

/// The `clinfo --raw` properties of `tools/clinfo-limits.txt`.
const CLINFO_LIMITS: &[&str] =
    &["CL_PLATFORM_NAME", "CL_DEVICE_NAME", "CL_DEVICE_MAX_MEM_ALLOC_SIZE", "CL_DEVICE_GLOBAL_MEM_SIZE"];

/// The sysfs attribute patterns of one device, verbatim. `*` matches within one path component.
/// Nothing that can change state or leak the firmware image is on the list (no `config`, `rom`,
/// `remove`, `rescan`, `reset`, `driver_override` or `resource*`). The runtime power attributes
/// are not here: they are read first, by `devices/<dev>/power.txt`, because reading the
/// attributes below can wake a suspended GPU. The SR-IOV administration files named here are the
/// plain values; the write-only `.bulk_profile` and `stop` files are not. `device_uid` is not
/// here either: it is a stable per-card identifier, and the redaction rules do not recognise it.
const DEVICE_SYSFS_PATTERNS: &str = "vendor device revision class subsystem_vendor subsystem_device \
current_link_speed current_link_width max_link_speed max_link_width \
numa_node local_cpulist reset_method enable irq \
uevent modalias boot_vga sriov_numvfs sriov_totalvfs sriov_drivers_autoprobe \
sriov_offset sriov_stride sriov_vf_device sriov_vf_total_msix \
sriov_admin/pf/profile/exec_quantum_ms sriov_admin/pf/profile/preempt_timeout_us \
sriov_admin/pf/profile/sched_priority \
sriov_admin/vf*/profile/exec_quantum_ms sriov_admin/vf*/profile/preempt_timeout_us \
sriov_admin/vf*/profile/sched_priority sriov_admin/vf*/profile/vram_quota \
aer_dev_correctable aer_dev_fatal aer_dev_nonfatal survivability_mode survivability_info/* gpu_health \
vram_d3cold_threshold lb_* auto_link_downgrade_* \
tile*/physical_vram_size_bytes \
tile*/gt*/ccs_mode tile*/gt*/num_cslices \
tile*/gt*/freq0/*_freq tile*/gt*/freq0/power_profile tile*/gt*/freq0/throttle/* \
tile*/gt*/gtidle/* \
tile*/gt*/engines/*/* \
hwmon/hwmon*/* \
drm/card*/dev drm/renderD*/dev \
drm/card*/gt_*_freq_mhz drm/card*/gt/gt*/* drm/card*/engine/*/*";

/// The lines of `modinfo` output worth keeping: identity, version, dependencies and the parameter
/// list. The `alias`, `firmware` and `import_ns` lines are tens of kilobytes of tables.
const MODINFO_KEEP: &[&str] = &[
    "filename:",
    "version:",
    "vermagic:",
    "intree:",
    "depends:",
    "description:",
    "license:",
    "name:",
    "parm:",
    "parmtype:",
];

/// The argv[0] for a tool that usually lives in an sbin directory: `name` when it is on PATH,
/// else `/usr/sbin/<name>` or `/sbin/<name>` when executable. Ordinary users often have no sbin
/// directory on PATH (modinfo, dkms and ldconfig live there).
fn sbin_tool(name: &str) -> String {
    if find_in_path(name).is_some() {
        return name.to_owned();
    }
    for dir in ["/usr/sbin/", "/sbin/"] {
        let path = format!("{dir}{name}");
        if is_executable(Path::new(&path)) {
            return path;
        }
    }
    name.to_owned()
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// A command source whose argv is built at run time.
fn command(rel_path: &str, argv: &[String], profile: Profile, why: &'static str) -> Source {
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    Source::command(rel_path, &argv, profile, why)
}

/// A builtin source that owns what it needs.
fn builtin(
    rel_path: &str,
    produce: impl Fn(&dyn Reader) -> Vec<crate::bundle::source::Produced> + Send + Sync + 'static,
    profile: Profile,
    why: &'static str,
) -> Source {
    Source::builtin(rel_path, Box::new(produce), profile, why)
}

/// The host-wide system sources: OS, CPU, environment, containers, DMI and loader.
fn system_sources(tools: &Tools) -> Vec<Source> {
    let mut out = Vec::new();
    if Path::new("/etc/os-release").exists() {
        out.push(Source::file(
            "system/os-release",
            "/etc/os-release",
            Profile::Minimal,
            "Distribution identification.",
        ));
    } else {
        out.push(builtin(
            "system/os-release",
            |reader| system::os_release_fallback_builtin(reader, "system/os-release"),
            Profile::Minimal,
            "Distribution identification.",
        ));
    }
    out.push(builtin(
        "system/uname.txt",
        |reader| system::uname_builtin(reader, "system/uname.txt"),
        Profile::Minimal,
        "Kernel release and machine type.",
    ));
    out.push(Source::file("system/cmdline", "/proc/cmdline", Profile::Minimal, "Kernel command line."));
    out.push(Source::file("system/modules", "/proc/modules", Profile::Minimal, "Loaded kernel modules."));
    out.push(builtin(
        "system/cpuinfo",
        |reader| state::cpuinfo_summary(reader, "system/cpuinfo", Path::new("/proc/cpuinfo")),
        Profile::Default,
        "Host CPU model and features, one block per kind of CPU.",
    ));
    for name in ["meminfo", "interrupts"] {
        out.push(Source::file(
            &format!("system/{name}"),
            format!("/proc/{name}"),
            Profile::Default,
            "Host CPU, memory and interrupt layout.",
        ));
    }
    // Without CAP_SYS_ADMIN the kernel prints every address as zero, which says nothing.
    out.push(
        Source::file(
            "system/iomem",
            "/proc/iomem",
            Profile::Default,
            "Host CPU, memory and interrupt layout.",
        )
        .gate(Gate::SysAdmin)
        .available(system::has_sys_admin),
    );
    // The kernel refuses to open /proc/mtrr without CAP_SYS_ADMIN, although the file is 0644.
    out.push(
        Source::file(
            "system/mtrr",
            "/proc/mtrr",
            Profile::Default,
            "Memory type ranges the firmware set up.",
        )
        .gate(Gate::SysAdmin)
        .available(system::has_sys_admin),
    );
    out.push(Source::file(
        "system/pci-devices",
        "/proc/bus/pci/devices",
        Profile::Default,
        "PCI devices, BARs and IRQs as the kernel lists them.",
    ));
    out.push(builtin(
        "system/clocks.txt",
        |reader| system::clocks_builtin(reader, "system/clocks.txt"),
        Profile::Minimal,
        "Realtime, monotonic and boot clocks read together, suspends this boot and the local UTC offset.",
    ));
    out.push(builtin(
        "system/env.txt",
        |_| system::env_builtin("system/env.txt"),
        Profile::Minimal,
        "Environment variables that change GPU runtime behaviour.",
    ));
    out.push(builtin(
        "system/id.txt",
        |reader| system::id_builtin(reader, "system/id.txt"),
        Profile::Minimal,
        "Which user, groups and capabilities the collection ran with.",
    ));
    out.push(builtin(
        "system/container.txt",
        |reader| system::container_builtin(reader, "system/container.txt"),
        Profile::Minimal,
        "Whether the collection ran inside a container.",
    ));
    out.push(Source::command(
        "system/virt.txt",
        &["systemd-detect-virt"],
        Profile::Default,
        "Virtualisation the host runs under.",
    ));
    out.push(Source::command(
        "system/virt-container.txt",
        &["systemd-detect-virt", "--container"],
        Profile::Default,
        "Container runtime the collection ran under.",
    ));
    out.push(builtin(
        "system/state.txt",
        |reader| {
            state::state_report(
                reader,
                "system/state.txt",
                &state::state_probes(),
                Path::new("/proc/version"),
            )
        },
        Profile::Minimal,
        "Kernel taint flags, driver build, suspend counters and crash handling.",
    ));
    out.push(builtin(
        "system/memory-limits.txt",
        |reader| state::memory_context(reader, "system/memory-limits.txt"),
        Profile::Full,
        "Memory pressure, huge pages and the locked memory limit.",
    ));
    out.push(builtin(
        "system/icd.txt",
        |reader| usermode::driver_manifests(reader, Path::new("/"), "system/icd.txt"),
        Profile::Default,
        "OpenCL, Vulkan and EGL drivers and layers the loaders will find.",
    ));
    out.push(
        builtin(
            "system/umd-config.txt",
            |reader| {
                usermode::user_mode_config(
                    reader,
                    Path::new("/"),
                    &usermode::UserDirs::from_environment(),
                    "system/umd-config.txt",
                )
            },
            Profile::Default,
            "Driver configuration overrides and shader and compiler cache state.",
        )
        // The home directory and the working directory can be on a network file system that stalls.
        .group(USER_FILES_GROUP),
    );
    out.push(builtin(
        "system/security.txt",
        |reader| system::security_builtin(reader, "system/security.txt", Path::new("/sys/firmware/efi")),
        Profile::Minimal,
        "Kernel and LSM settings that restrict GPU and log access, and Secure Boot.",
    ));
    out.extend(host_feature_sources(tools));
    out.push(builtin(
        "system/dev-dri.txt",
        |reader| system::dev_dri_builtin(reader, "system/dev-dri.txt"),
        Profile::Minimal,
        "Ownership and permissions of the GPU device nodes.",
    ));
    out.push(builtin(
        "system/dmi.txt",
        |reader| system::probe_builtin(reader, "system/dmi.txt", &system::dmi_probes()),
        Profile::Minimal,
        "Platform vendor, model and BIOS version.",
    ));
    out.push(
        builtin(
            "system/smbios.txt",
            |reader| vec![smbios::smbios(reader, "system/smbios.txt")],
            Profile::Default,
            "BIOS, board, PCI slot, memory module and IPMI data from the SMBIOS table, without serial numbers.",
        )
        .gate(Gate::Root),
    );
    out.push(
        Source::tree(
            "system/dmi-serials/",
            "/sys/class/dmi/id",
            &["product_serial", "product_uuid", "board_serial", "chassis_serial"],
            Profile::Minimal,
            "Platform serial numbers and UUID; omitted while redacting.",
        )
        .gate(Gate::Root)
        .identifying(),
    );
    out.push(
        command(
            "system/ldconfig.txt",
            &ldconfig_argv(),
            Profile::Minimal,
            "Which GPU runtime libraries the loader can find.",
        )
        .keep_lines(&[
            "libze_",
            "libigc",
            "libigdgmm",
            "libOpenCL",
            "libva",
            "libigsc",
            "libmetee",
            "libvulkan",
            "libgallium",
            "libEGL",
            "libGL.so",
            "libGLX",
            "libGLESv",
            "libgbm",
            "libdrm",
            "libvpl",
            "libmfx",
            "libvk",
            "libsycl",
            "libur_",
            "libigdmd",
            "libigdml",
        ]),
    );
    out.push(
        builtin(
            "system/gpu-runtime.txt",
            |reader| runtime::gpu_runtime(reader, "system/gpu-runtime.txt", &ldconfig_argv()),
            Profile::Minimal,
            "Exact compute runtime versions: ocloc and the files the GPU runtime libraries resolve to.",
        )
        .timeout(runtime::SOURCE_TIMEOUT),
    );
    out
}

/// The sources that exist only on some hosts: the SELinux denials and the WSL GPU path.
/// The NUMA, huge page and IOMMU settings; they name each selected GPU, so they need the options.
fn placement_sources(options: &SourceOptions) -> Vec<Source> {
    let places: Vec<numa::GpuPlace> = options
        .devices
        .iter()
        .map(|d| numa::GpuPlace { dir_name: d.bdf.dir_name(), os_path: PathBuf::from(&d.os_path) })
        .collect();
    let dirs: Vec<String> = places.iter().map(|p| p.dir_name.clone()).collect();
    vec![
        builtin(
            "system/numa.txt",
            move |reader| {
                let roots = numa::NumaRoots {
                    nodes: Path::new(numa::NODE_DIR),
                    mm: Path::new(numa::MM_DIR),
                    balancing: Path::new(numa::NUMA_BALANCING),
                };
                numa::numa_report(reader, &roots, &places, "system/numa.txt")
            },
            Profile::Minimal,
            "NUMA nodes, huge pages and the NUMA placement of each GPU.",
        ),
        builtin(
            "system/iommu.txt",
            move |reader| {
                let roots = numa::IommuRoots {
                    units: Path::new(pcie::IOMMU_CLASS_DIR),
                    groups: Path::new(IOMMU_GROUPS_DIR),
                    cmdline: Path::new(numa::CMDLINE),
                };
                numa::iommu_report(reader, &roots, &dirs, "system/iommu.txt")
            },
            Profile::Minimal,
            "IOMMU units, boot options and group types of the host.",
        ),
    ]
}

fn host_feature_sources(tools: &Tools) -> Vec<Source> {
    let mut out = Vec::new();
    // Only where SELinux is active: elsewhere there are no AVC denials to look for.
    if tools.selinux {
        out.push(
            builtin(
                "system/selinux-denials.txt",
                |reader| {
                    selinux::selinux_denials(
                        reader,
                        Path::new(selinux::AUDIT_LOG),
                        "system/selinux-denials.txt",
                    )
                },
                Profile::Default,
                "SELinux denials of GPU device access from the audit log.",
            )
            .gate(Gate::Root),
        );
    }
    if tools.wsl {
        out.push(builtin(
            "system/wsl.txt",
            |reader| wsl::wsl_report(reader, Path::new("/"), "system/wsl.txt"),
            Profile::Minimal,
            "The WSL GPU path: /dev/dxg and the Windows driver package's Linux libraries.",
        ));
    }
    out
}

/// The loader cache listing, `ldconfig -p`, shared by `system/ldconfig.txt` and
/// `system/gpu-runtime.txt`.
fn ldconfig_argv() -> Vec<String> {
    vec![sbin_tool("ldconfig"), "-p".to_owned()]
}

/// The PCI addresses of the selected GPUs and of every bridge above them, for the kernel log extract.
fn gpu_and_bridge_addresses(options: &SourceOptions) -> Vec<String> {
    let mut out = Vec::new();
    for device in &options.devices {
        out.push(device.bdf.to_string());
        out.extend(upstream_bridges(&device.os_path).into_iter().map(|bridge| bridge.to_string()));
    }
    out
}

/// The kernel sources: kernel logs, driver versions, firmware and module parameters.
fn kernel_sources(options: &SourceOptions) -> Vec<Source> {
    let mut out = Vec::new();
    // A time window reaches back over reboots, so it replaces the separate previous-boot log.
    let boots: &[Boot] =
        if options.since.is_some() { &[Boot::Current] } else { &[Boot::Current, Boot::Previous] };
    for &boot in boots {
        let previous = boot == Boot::Previous;
        let rel_path = if previous { "kernel/kmsg-prev-boot.txt" } else { "kernel/kmsg.txt" };
        let why = if previous {
            "Kernel log of the previous boot, for crashes and hangs."
        } else if options.since.is_some() {
            "Kernel log of the --since window, from the journal, across reboots."
        } else {
            "Kernel log of the current boot, with driver and GPU messages."
        };
        let since = options.since;
        let path = rel_path.to_owned();
        let scope = crate::kernel_log::Scope::new(&gpu_and_bridge_addresses(options));
        out.push(
            builtin(
                rel_path,
                move |reader| kernel_log(reader, &path, boot, since, &scope),
                if previous { Profile::Default } else { Profile::Minimal },
                why,
            )
            .gate(Gate::KernelLog)
            .timeout(kmsg::source_timeout(since))
            .tail(),
        );
    }
    let devices = options.devices.clone();
    let (since, profile) = (options.since, options.profile);
    out.push(
        builtin(
            history::HISTORY_PATH,
            move |_| history::gpu_history(history::HISTORY_PATH, &devices, since, profile),
            Profile::Default,
            "Kernel events of each GPU over the last 30 days: page faults, resets, timeouts, wedged, PCI error recovery.",
        )
        .gate(Gate::KernelLog)
        .timeout(kmsg::JOURNAL_WINDOW_TIMEOUT),
    );
    out.push(
        command(
            "kernel/modinfo-xe.txt",
            &[sbin_tool("modinfo"), "xe".to_owned()],
            Profile::Minimal,
            "Version and parameters of the xe kernel driver.",
        )
        .keep_lines(MODINFO_KEEP),
    );
    out.push(
        command(
            "kernel/modinfo-i915.txt",
            &[sbin_tool("modinfo"), "i915".to_owned()],
            Profile::Default,
            "Version and parameters of the i915 kernel driver.",
        )
        .keep_lines(MODINFO_KEEP),
    );
    out.push(builtin(
        "kernel/config.txt",
        |reader| {
            let release =
                probes::read_value(reader, Path::new("/proc/sys/kernel/osrelease")).unwrap_or_default();
            state::kernel_config(
                reader,
                "kernel/config.txt",
                Path::new(state::PROC_CONFIG_GZ),
                Path::new(state::BOOT_DIR),
                &release,
            )
        },
        Profile::Minimal,
        "Kernel build configuration for the GPU driver, debug checks and IOMMU.",
    ));
    out.push(builtin(
        "kernel/modprobe-config.txt",
        |reader| {
            let dirs: Vec<&Path> = state::MODPROBE_DIRS.iter().map(Path::new).collect();
            state::module_configuration(
                reader,
                "kernel/modprobe-config.txt",
                &dirs,
                Path::new("/sys/kernel/config/xe"),
                Path::new("/sys/module/firmware_class/parameters/path"),
            )
        },
        Profile::Default,
        "modprobe options and blacklists for the GPU modules, and the xe configfs state.",
    ));
    out.push(command(
        "kernel/dkms.txt",
        &[sbin_tool("dkms"), "status".to_owned()],
        Profile::Default,
        "Out-of-tree kernel modules.",
    ));
    out.push(builtin(
        "kernel/firmware.txt",
        |reader| {
            let custom = probes::read_value(reader, Path::new("/sys/module/firmware_class/parameters/path"));
            let release =
                probes::read_value(reader, Path::new("/proc/sys/kernel/osrelease")).unwrap_or_default();
            let search = system::firmware_search_path(custom.as_deref(), &release);
            system::firmware_builtin("kernel/firmware.txt", &sbin_tool("modinfo"), &search)
        },
        Profile::Default,
        "GPU firmware the drivers request and whether each is installed; the firmware blobs installed.",
    ));
    out.push(
        Source::tree(
            "kernel/xe-parameters/",
            "/sys/module/xe/parameters",
            &["*"],
            Profile::Default,
            "Current xe driver module parameters.",
        )
        .gate(Gate::Root),
    );
    out.push(
        Source::file(
            "kernel/drm-debug.txt",
            "/sys/module/drm/parameters/debug",
            Profile::Default,
            "DRM debug message mask.",
        )
        .gate(Gate::Root),
    );
    out
}

/// The per-device sysfs, link, debugfs, coredump, firmware crash log and RAS counter sources.
fn device_sources(options: &SourceOptions) -> Vec<Source> {
    let mut out = Vec::new();
    // First, before any source reads an attribute that can wake a suspended GPU.
    for device in &options.devices {
        let rel_path = format!("devices/{}/power.txt", device.bdf.dir_name());
        let (path, bdf, os_path) = (rel_path.clone(), device.bdf, device.os_path.clone());
        out.push(
            builtin(
                &rel_path,
                move |reader| {
                    pcie::power_state_snapshot(reader, Path::new(PCI_DEVICES_DIR), &bdf, &os_path, &path)
                },
                Profile::Minimal,
                "Runtime power state of the GPU and its bridges, read before anything wakes it.",
            )
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let dir = device.bdf.dir_name();
        let patterns = split_words(DEVICE_SYSFS_PATTERNS);
        let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
        // A few attributes (late-binding firmware versions, link downgrade status) are owner-only.
        out.push(
            Source::tree(
                &format!("devices/{dir}/sysfs/"),
                &device.os_path,
                &patterns,
                Profile::Minimal,
                "PCI, link, frequency, engine and SR-IOV attributes from sysfs.",
            )
            .gate(Gate::Root)
            .touches(Touch::Driver(device.bdf))
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_path = format!("devices/{}/links.txt", device.bdf.dir_name());
        let (path, os_path) = (rel_path.clone(), device.os_path.clone());
        out.push(
            builtin(
                &rel_path,
                move |_| system::links_builtin(&path, &os_path),
                Profile::Minimal,
                "Driver binding, IOMMU group, parent function and virtual functions of the device.",
            )
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_path = format!("devices/{}/bars.txt", device.bdf.dir_name());
        let (path, bdf) = (rel_path.clone(), device.bdf);
        out.push(
            builtin(
                &rel_path,
                move |reader| pcie::bar_layout(reader, Path::new(PCI_DEVICES_DIR), &bdf, &path),
                Profile::Minimal,
                "BAR addresses and sizes, and the sizes a resizable BAR accepts.",
            )
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_path = format!("devices/{}/iommu.txt", device.bdf.dir_name());
        let (path, bdf) = (rel_path.clone(), device.bdf);
        out.push(
            builtin(
                &rel_path,
                move |reader| {
                    pcie::iommu_state(
                        reader,
                        Path::new(PCI_DEVICES_DIR),
                        Path::new(IOMMU_GROUPS_DIR),
                        &bdf,
                        &path,
                    )
                },
                Profile::Minimal,
                "IOMMU group, translation type and reserved regions of the device.",
            )
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_path = format!("devices/{}/display.txt", device.bdf.dir_name());
        let (path, os_path) = (rel_path.clone(), device.os_path.clone());
        out.push(
            builtin(
                &rel_path,
                move |reader| display::connectors(reader, Path::new(&os_path), &path),
                Profile::Default,
                "Display connectors with status, modes and a decoded EDID without serial number.",
            )
            .touches(Touch::Driver(device.bdf))
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_dir = format!("devices/{}/debugfs/", device.bdf.dir_name());
        let (dir, bdf) = (rel_dir.clone(), device.bdf);
        out.push(
            builtin(
                &rel_dir,
                move |reader| debugfs::debugfs_builtin(reader, Path::new(debugfs::DEBUGFS_DRI), &dir, &bdf),
                Profile::Default,
                "Driver internals: engines, topology, firmware and GuC state, memory managers, display.",
            )
            .gate(Gate::Root)
            .touches(Touch::Driver(device.bdf))
            .group(&device_group(device)),
        );
    }
    for device in &options.devices {
        let rel_dir = format!("devices/{}/guc-log/", device.bdf.dir_name());
        let (dir, bdf) = (rel_dir.clone(), device.bdf);
        out.push(
            builtin(
                &rel_dir,
                move |reader| debugfs::guc_log_builtin(reader, Path::new(debugfs::DEBUGFS_DRI), &dir, &bdf),
                Profile::Full,
                "GuC firmware log of each GT (up to 4 MiB each).",
            )
            .gate(Gate::Root)
            .touches(Touch::Driver(device.bdf))
            .group(&device_group(device)),
        );
    }
    // One read of the kernel log serves every device. Keep::Head keeps the oldest bytes of a ring
    // larger than the cap; the read is non-blocking.
    let shared_log: Arc<OnceLock<Arc<kmsg::KmsgRead>>> = Arc::default();
    // Saved buffers, not the hardware: a group of its own, so that I/O errors from the device do
    // not skip them.
    for device in &options.devices {
        let dir_rel = format!("dumps/{}/", device.bdf.dir_name());
        let (dir, bdf, os_path) = (dir_rel.clone(), device.bdf, device.os_path.clone());
        let log = Arc::clone(&shared_log);
        out.push(
            builtin(
                &dir_rel,
                move |reader| {
                    let index =
                        debugfs::IndexInputs {
                            xe_bound: debugfs::bound_to_xe(Path::new(&os_path)),
                            kmsg: &|| {
                                Arc::clone(log.get_or_init(|| {
                                    Arc::new(kmsg::read_kmsg(Path::new(kmsg::KMSG_PATH), None))
                                }))
                            },
                            clocks: &crate::sys::unix::clocks_now,
                        };
                    let mut dumps = debugfs::devcoredump_builtin(
                        reader,
                        Path::new(debugfs::DEVCOREDUMP_CLASS_DIR),
                        &dir,
                        &bdf,
                        &index,
                    );
                    dumps.extend(debugfs::i915_error_state(reader, Path::new(&os_path), &dir));
                    dumps
                },
                Profile::Minimal,
                "Device coredumps and the i915 error state the driver captured after a hang or crash.",
            )
            .gate(Gate::Root)
            .group(&format!("{}:dumps", device_group(device)))
            .cap(debugfs::DEVCOREDUMP_MAX),
        );
    }
    // The binary and the text are separate sources because redaction applies to a whole source.
    // They are read by intel_vsec and pmt_class, not the GPU driver, so they have a guard group of
    // their own: on an Arc Pro B70 with a 7.2.8 test kernel, reading a crash log region oopsed in
    // intel_pmt_read (stock 7.3.8 reads it), and in the device group that cost every later read of
    // the device (lspci, xpu-smi). The text comes first, so the region identities survive a binary
    // read that fails.
    for device in &options.devices {
        let dir_rel = format!("dumps/{}/", device.bdf.dir_name());
        let group = format!("{}:pmt", device_group(device));
        for (kind, glob, rows) in [
            (
                PmtKind::Crashlog,
                "crashlog",
                [
                    (".txt", PmtPart::Info, "Identity and state of each firmware crash log region."),
                    (
                        ".bin",
                        PmtPart::Binary,
                        "Raw firmware crash log regions of the platform telemetry interface.",
                    ),
                ],
            ),
            (
                PmtKind::Telemetry,
                "telem",
                [
                    (".txt", PmtPart::Info, "Guid, size and offset of each platform telemetry region."),
                    (
                        ".bin",
                        PmtPart::Binary,
                        "Raw telemetry regions of the platform telemetry interface; decode with the region's guid.",
                    ),
                ],
            ),
        ] {
            for (suffix, part, why) in rows {
                let (dir, os_path) = (dir_rel.clone(), device.os_path.clone());
                let mut source = builtin(
                    &format!("{dir_rel}pmt-{glob}*{suffix}"),
                    move |reader| pmt_regions(reader, Path::new(PMT_CLASS_DIR), &dir, &os_path, kind, part),
                    Profile::Default,
                    why,
                )
                .gate(Gate::Root)
                .touches(Touch::Driver(device.bdf))
                .group(&group);
                if part == PmtPart::Binary {
                    source = source.binary();
                }
                out.push(source);
            }
        }
    }
    for device in &options.devices {
        let rel_path = format!("devices/{}/ras-counters.json", device.bdf.dir_name());
        let (path, bdf) = (rel_path.clone(), device.bdf);
        out.push(
            builtin(
                &rel_path,
                move |_| vec![drm_ras::counters_artifact(&path, &drm_ras::read_counters(&bdf))],
                Profile::Minimal,
                "Error counters of the device from the kernel's drm-ras interface.",
            )
            .gate(Gate::Root)
            .touches(Touch::Driver(device.bdf))
            .group(&device_group(device)),
        );
    }
    out
}

/// Host sources that touch the GPU's driver, so they come after the per-device power state has been
/// recorded: the management engine attributes of the GPU, the backlight of a panel on the GPU and
/// the usage statistics of the processes that hold it open can each resume a runtime-suspended
/// device.
fn late_host_sources(options: &SourceOptions, tools: &Tools) -> Vec<Source> {
    let devices = options.devices.clone();
    let sampled = options.devices.clone();
    let mut out = vec![
        builtin(
            "system/platform-devices.txt",
            |reader| platform::platform_devices(reader, Path::new(SYSFS), "system/platform-devices.txt"),
            Profile::Minimal,
            "Management engine firmware, flash partitions, telemetry regions and perf events.",
        )
        // The `fw_status` and `fw_ver` of the mei-gsc devices of a GPU go to its registers, and the
        // class directory does not say which GPU: any unhealthy one blocks it.
        .touches(Touch::AllGpus),
        builtin(
            "system/power.txt",
            |reader| platform::power_context(reader, Path::new(SYSFS), "system/power.txt"),
            Profile::Default,
            "Power supplies, platform profile, power limits, temperatures and CPU governor.",
        ),
        builtin(
            "system/drm-clients.txt",
            |reader| drm_clients::drm_clients(reader, "system/drm-clients.txt"),
            Profile::Default,
            "Processes that hold the GPU open and their memory and engine use.",
        )
        .gate(Gate::Root)
        .touches(Touch::AllGpus)
        .group(CLIENTS_GROUP),
        builtin(
            "system/display-session.txt",
            move |reader| {
                session::display_session(
                    reader,
                    Path::new(debugfs::DEBUGFS_DRI),
                    &devices,
                    "system/display-session.txt",
                )
            },
            Profile::Default,
            "Login sessions (type, desktop, seat, state) and the process that holds DRM master on each GPU.",
        )
        .timeout(session::SOURCE_TIMEOUT)
        .group(CLIENTS_GROUP),
        builtin(
            "system/gpu-activity.txt",
            move |reader| {
                activity::gpu_activity(
                    reader,
                    &sampled,
                    Path::new(debugfs::DEBUGFS_DRI),
                    Path::new("/proc"),
                    "system/gpu-activity.txt",
                )
            },
            Profile::Default,
            "Two readings 2 s apart: each GT's frequency, idle residency and throttle reasons, and each client's engine use.",
        )
        .timeout(activity::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(CLIENTS_GROUP),
    ];
    // The firmware tool talks to the GPU's management engine interface, which can wake the device.
    if tools.igsc {
        out.push(
            builtin(
                "system/igsc.txt",
                |_| igsc::igsc_versions("system/igsc.txt"),
                Profile::Default,
                "GSC firmware, firmware data and option ROM versions of each discrete GPU.",
            )
            .gate(Gate::Root)
            .available(system::any_mei_node_accessible)
            .timeout(igsc::SOURCE_TIMEOUT)
            .group(IGSC_GROUP),
        );
    }
    if tools.ipmitool {
        out.extend(bmc_sources());
    }
    out
}

/// The baseboard management controller rows, read in band through the kernel's IPMI interface.
///
/// A controller that does not answer stalls only its own guard group. The event log dates are in
/// the controller's local time, so the clock row is what relates them to the host's.
fn bmc_sources() -> Vec<Source> {
    let row = |rel_path: &str, argv: &[&str], timeout: u64, why: &'static str| {
        Source::command(rel_path, argv, Profile::Default, why)
            .gate(Gate::Root)
            .available(system::ipmi_device_usable)
            .unavailable_reason(system::ipmi_missing_reason)
            .denied_marker(IPMI_OPEN_FAILURE)
            .timeout(Duration::from_secs(timeout))
            .group(BMC_GROUP)
    };
    vec![
        row(
            "system/bmc-info.txt",
            &["ipmitool", "mc", "info"],
            20,
            "Firmware version and capabilities of the baseboard management controller.",
        ),
        row(
            "system/bmc-clock.txt",
            &["ipmitool", "sel", "time", "get"],
            10,
            "The controller's clock, to relate its event log dates to the host's.",
        ),
        row(
            "system/bmc-sel.txt",
            &["ipmitool", "sel", "elist"],
            120,
            "System event log of the baseboard management controller; --since does not filter it.",
        )
        .cap(BMC_SEL_MAX)
        .tail(),
        row(
            "system/bmc-sensors.txt",
            &["ipmitool", "sdr", "elist"],
            60,
            "Temperature, power and fan sensors of the baseboard management controller.",
        ),
        row(
            "system/bmc-fru.txt",
            &["ipmitool", "fru", "print"],
            60,
            "Field replaceable unit inventory (serial numbers, asset and service tags, Extra fields and GUIDs are redacted).",
        ),
    ]
}

/// The `--pid` sources: one directory per process, read through a guard group of its own (its
/// memory map lock can be held by a thread stuck in the driver).
fn process_sources(options: &SourceOptions) -> Vec<Source> {
    options
        .pids
        .iter()
        .map(|&pid| {
            let dir = format!("processes/{pid}/");
            let path = dir.clone();
            builtin(
                &dir,
                move |reader| {
                    process::process_report(reader, Path::new("/"), &Path::new("/proc").join(pid.to_string()), &path)
                },
                Profile::Minimal,
                "GPU device nodes, container context, libraries, runtime environment and thread wait states of a process (--pid).",
            )
            .gate(Gate::Root)
            .timeout(PROCESS_TIMEOUT)
            .group(&format!("process:{pid}"))
        })
        .collect()
}

/// The lspci sources: the host listings and, per device, the device and its upstream bridges.
fn pci_sources(options: &SourceOptions) -> Vec<Source> {
    let mut out = vec![
        Source::command(
            "pci/lspci-nn.txt",
            &["lspci", "-nn"],
            Profile::Default,
            "PCI devices with numeric ids.",
        ),
        Source::command("pci/lspci-tree.txt", &["lspci", "-tv"], Profile::Default, "PCI topology as a tree."),
    ];
    for device in &options.devices {
        let dir = format!("pci/{}/", device.bdf.dir_name());
        out.push(
            builtin(
                &format!("{dir}link-chain.txt"),
                {
                    let (path, bdf, os_path) =
                        (format!("{dir}link-chain.txt"), device.bdf, device.os_path.clone());
                    move |reader| pcie::link_chain(reader, Path::new(PCI_DEVICES_DIR), &bdf, &os_path, &path)
                },
                Profile::Minimal,
                "Link speed, width, error counters, power state and ACS of the GPU and every bridge above it.",
            )
            .gate(Gate::SysAdmin)
            .group(&device_group(device)),
        );
        let mut targets = vec![(device.bdf, Profile::Minimal)];
        targets
            .extend(upstream_bridges(&device.os_path).into_iter().map(|bridge| (bridge, Profile::Default)));
        for (bdf, profile) in targets {
            let why = if bdf == device.bdf {
                "PCI capabilities, link state and errors of the GPU."
            } else {
                "PCI capabilities and link state of an upstream bridge."
            };
            out.push(
                command(
                    &format!("{dir}lspci-vvv-{}.txt", bdf.dir_name()),
                    &[
                        "lspci".to_owned(),
                        "-vvv".to_owned(),
                        "-nn".to_owned(),
                        "-s".to_owned(),
                        bdf.to_string(),
                    ],
                    profile,
                    why,
                )
                .gate(Gate::SysAdmin)
                .denied_marker("<access denied>")
                .group(&device_group(device)),
            );
        }
    }
    for device in &options.devices {
        let rel_path = format!("pci/{}/lspci-xxxx.txt", device.bdf.dir_name());
        let (path, bdf) = (rel_path.clone(), device.bdf);
        out.push(
            builtin(
                &rel_path,
                move |_| pci_config::config_dump(&path, &bdf),
                Profile::Default,
                "Raw PCI configuration space, including extended capabilities, without the serial number.",
            )
            .gate(Gate::SysAdmin)
            .timeout(pci_config::SOURCE_TIMEOUT)
            .group(&device_group(device))
            .available(system::has_sys_admin),
        );
    }
    out
}

/// A user-mode tool that opens the render node: it needs access to it, runs in its own guard
/// The observation settings and whether the collection runs as root, for the metrics check.
fn metrics_access(reader: &dyn Reader) -> level_zero::metrics::Access {
    let settings: Vec<(&str, Option<String>)> = level_zero::metrics::PARANOID_SYSCTLS
        .iter()
        .map(|path| (*path, probes::read_value(reader, Path::new(path))))
        .collect();
    level_zero::metrics::Access::new(&settings, system::is_root())
}

/// group and has the tool time limit. A tool that crashes is recorded as failed with its signal.
fn tool_source(rel_path: &str, argv: &[&str], profile: Profile, why: &'static str) -> Source {
    Source::command(rel_path, argv, profile, why)
        .gate(Gate::DeviceAccess)
        .timeout(TOOL_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(TOOL_GROUP)
}

/// The host log and the user-mode tool sources. `clinfo` and `vainfo` always have a row (a missing
/// tool is reported as not installed); the others only exist where the tool is installed.
fn tool_sources(options: &SourceOptions, tools: &Tools) -> Vec<Source> {
    let mut out = vec![
        Source::file("system/syslog", "/var/log/syslog", Profile::Full, "Host system log.")
            .gate(Gate::KernelLog)
            .tail()
            .cap(SYSLOG_MAX),
    ];
    out.push(tool_source("tools/clinfo.txt", &["clinfo"], Profile::Full, "OpenCL platforms and devices."));
    out.push(tool_source(
        "tools/clinfo-list.txt",
        &["clinfo", "-l"],
        Profile::Default,
        "OpenCL platforms and devices, one line each.",
    ));
    // `--prop` queries only these properties; an older clinfo without it ignores the unknown option
    // and prints the whole raw listing, which the line filter cuts to the same lines.
    out.push(
        tool_source(
            "tools/clinfo-limits.txt",
            &[
                "clinfo",
                "--raw",
                "--prop",
                "CL_PLATFORM_NAME",
                "--prop",
                "CL_DEVICE_NAME",
                "--prop",
                "CL_DEVICE_MAX_MEM_ALLOC_SIZE",
                "--prop",
                "CL_DEVICE_GLOBAL_MEM_SIZE",
            ],
            Profile::Default,
            "Largest single allocation and global memory size of each OpenCL device.",
        )
        .keep_lines(CLINFO_LIMITS),
    );
    out.push(tool_source(
        "tools/vainfo.txt",
        &["vainfo"],
        Profile::Default,
        "Video acceleration driver, version and supported profiles.",
    ));
    if tools.vpl_inspect {
        out.push(tool_source(
            "tools/vpl-inspect.txt",
            &["vpl-inspect", "-b"],
            Profile::Default,
            "VPL implementations the dispatcher finds: library, acceleration mode, API version, device.",
        ));
        out.push(tool_source(
            "tools/vpl-inspect-caps.txt",
            &["vpl-inspect"],
            Profile::Full,
            "Decoder, encoder and VPP capabilities of each VPL implementation.",
        ));
    }
    out.push(
        builtin(
            "tools/level-zero.txt",
            |_| level_zero::info::level_zero_info("tools/level-zero.txt"),
            Profile::Default,
            "Level Zero drivers, devices, IP versions and Sysman state; the loader's driver search log.",
        )
        .gate(Gate::DeviceAccess)
        .available(system::any_render_node_accessible)
        .timeout(level_zero::info::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(level_zero::GROUP),
    );
    out.push(
        builtin(
            "tools/level-zero-metrics.txt",
            |reader| level_zero::metrics::level_zero_metrics("tools/level-zero-metrics.txt", &metrics_access(reader)),
            Profile::Default,
            "Level Zero metric groups, and whether a metric streamer and a query pool open; the runtime's metrics log.",
        )
        .gate(Gate::DeviceAccess)
        .available(system::any_render_node_accessible)
        .timeout(level_zero::metrics::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(level_zero::GROUP),
    );
    out.push(
        builtin(
            "tools/level-zero-build.txt",
            |_| level_zero::build::level_zero_build("tools/level-zero-build.txt"),
            Profile::Default,
            "Whether the graphics compiler builds a small kernel for each device: build log, time and native binary size.",
        )
        .gate(Gate::DeviceAccess)
        .available(system::any_render_node_accessible)
        .timeout(level_zero::build::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(level_zero::GROUP),
    );
    out.push(
        builtin(
            "tools/opencl-build.txt",
            |_| crate::sources::opencl_build::opencl_build("tools/opencl-build.txt"),
            Profile::Default,
            "Whether each GPU's OpenCL driver builds a small kernel from source: build log, time and binary size.",
        )
        .gate(Gate::DeviceAccess)
        .available(system::any_render_node_accessible)
        .timeout(crate::sources::opencl_build::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(level_zero::GROUP),
    );
    out.push(
        builtin(
            "tools/oneapi-logs.txt",
            |_| usermode::oneapi_logs(&usermode::UserDirs::from_environment(), "tools/oneapi-logs.txt"),
            Profile::Default,
            "The oneAPI loader logs of the invoking user, listed by name, size and time, not copied.",
        )
        .group(USER_FILES_GROUP),
    );
    if tools.vulkaninfo {
        out.push(tool_source(
            "tools/vulkaninfo.txt",
            &["vulkaninfo", "--summary"],
            Profile::Default,
            "Vulkan loader, drivers and devices.",
        ));
    }
    if tools.eglinfo {
        out.push(tool_source(
            "tools/eglinfo.txt",
            &["eglinfo", "-B"],
            Profile::Default,
            "EGL and OpenGL renderer and driver version per platform.",
        ));
    }
    if tools.sycl_ls {
        out.push(tool_source(
            "tools/sycl-ls.txt",
            &["sycl-ls"],
            Profile::Default,
            "SYCL platforms and devices.",
        ));
        out.push(
            builtin(
                "tools/sycl-ls-trace.txt",
                |_| crate::sources::sycl::sycl_ls_trace("tools/sycl-ls-trace.txt"),
                Profile::Default,
                "sycl-ls with SYCL_UR_TRACE=1: how Unified Runtime discovered its adapters and devices, and why one is missing.",
            )
            .gate(Gate::DeviceAccess)
            .timeout(crate::sources::sycl::TIMEOUT)
            .touches(Touch::AllGpus)
            .group(TOOL_GROUP),
        );
    }
    if tools.intel_gpu_top {
        out.push(tool_source(
            "tools/intel_gpu_top.txt",
            &["intel_gpu_top", "-L"],
            Profile::Default,
            "GPU devices and render nodes as the monitoring tool sees them.",
        ));
    }
    if tools.unitrace {
        out.push(
            Source::command(
                "tools/unitrace-version.txt",
                &["unitrace", "--version"],
                Profile::Default,
                "Version of the Level Zero, OpenCL and SYCL application tracer.",
            )
            .timeout(TOOL_TIMEOUT)
            .group(TOOL_GROUP),
        );
    }
    if tools.icpx {
        out.push(
            Source::command(
                "tools/icpx-version.txt",
                &["icpx", "--version"],
                Profile::Default,
                "Compiler version.",
            )
            .timeout(TOOL_TIMEOUT)
            .group(TOOL_GROUP),
        );
    }
    if tools.coredumpctl {
        let since = options.since;
        out.push(
            builtin(
                "tools/coredumpctl.txt",
                move |_| coredump::crash_list("tools/coredumpctl.txt", since),
                Profile::Default,
                "Recent user-space crashes (time, process, signal, program name).",
            )
            .timeout(coredump::SOURCE_TIMEOUT)
            .group(TOOL_GROUP),
        );
        out.push(
            builtin(
                "tools/coredump-*.txt",
                move |_| coredump::gpu_backtraces("tools/coredump-*.txt", since),
                Profile::Full,
                "Crash reports with stack traces of recent crashes in the GPU runtime libraries.",
            )
            .timeout(coredump::BACKTRACE_SOURCE_TIMEOUT)
            .group(TOOL_GROUP),
        );
    }
    let cap = tracefs::trace_cap(options.profile);
    let skip_top = options.trace.is_some();
    out.push(
        builtin(
            tracefs::SUMMARY_REL_PATH,
            move |reader| {
                let roots: Vec<_> = tracefs::tracefs_roots().collect();
                tracefs::active_traces(reader, &roots, tracefs::Limits { cap, skip_top })
            },
            Profile::Default,
            "Trace buffers already recording GPU events or running a tracer, with the tail of each.",
        )
        .gate(Gate::Root)
        .cap(cap)
        .tail()
        .timeout(tracefs::SOURCE_TIMEOUT)
        .group(tracefs::GROUP),
    );
    if let Some(recording) = &options.trace {
        out.extend(trace::sources(recording, system::is_root));
    }
    out
}

/// The `--probe` row, when asked for: the only source that submits work to a GPU.
///
/// [`crate::sources::sources_with`] puts it after every other source that reads, and the archive
/// is flushed to disk before it runs, so a host that crashes during the fill keeps what was
/// collected. It has a guard group of its own, so a hung tool before it does not skip it.
#[must_use]
pub fn probe_source(options: &SourceOptions) -> Option<Source> {
    options.probe.then(|| {
        builtin(
            "devices/probe.txt",
            |_| liveness::liveness_probe("devices/probe.txt"),
            Profile::Minimal,
            "Whether each GPU completes a small memory fill (--probe; submits work to the GPU).",
        )
        .gate(Gate::DeviceAccess)
        .available(system::any_render_node_accessible)
        .timeout(liveness::SOURCE_TIMEOUT)
        .touches(Touch::AllGpus)
        .group(PROBE_GROUP)
        .checkpoint()
    })
}

/// The `--nvm` rows, when asked for: the flash image of each GPU, copied as the kernel exposes it.
///
/// The reads go through the GPU's own flash controller, so they are gated like the driver reads
/// and run after every source that only reads; the archive is flushed to disk before each one.
/// A guard group of its own keeps a flash that does not answer from costing the device's other
/// sources.
#[must_use]
pub fn nvm_sources(options: &SourceOptions) -> Vec<Source> {
    if !options.nvm {
        return Vec::new();
    }
    options
        .devices
        .iter()
        .map(|device| {
            let rel_dir = format!("dumps/{}/", device.bdf.dir_name());
            let (dir, os_path) = (rel_dir.clone(), device.os_path.clone());
            builtin(
                &format!("{rel_dir}nvm*"),
                move |reader| nvm::nvm_images(reader, Path::new(&os_path), Path::new(nvm::DEV_DIR), &dir),
                Profile::Minimal,
                "Flash image of the GPU as the kernel exposes it, per partition, with its SHA-256 (--nvm).",
            )
            .gate(Gate::Root)
            .binary()
            .cap(nvm::NVM_PART_MAX)
            .timeout(nvm::TIMEOUT)
            .touches(Touch::Driver(device.bdf))
            .group(&format!("{}:nvm", device_group(device)))
            .checkpoint()
        })
        .collect()
}

/// The kernel messages logged while the collection ran; the last row of the table.
#[must_use]
pub fn kmsg_during_source(options: &SourceOptions) -> Source {
    let scope = crate::kernel_log::Scope::new(&gpu_and_bridge_addresses(options));
    kmsg_during_row(options, move |ring, realtime| {
        kmsg::kernel_log_during("kernel/kmsg-during.txt", ring, realtime, &scope)
    })
}

/// The row of [`kmsg_during_source`] with what it runs supplied: the start on the ring's clock and
/// on the wall clock.
pub(crate) fn kmsg_during_row(
    options: &SourceOptions,
    run: impl Fn(Option<Duration>, Option<Duration>) -> Vec<crate::bundle::source::Produced>
    + Send
    + Sync
    + 'static,
) -> Source {
    let (ring, realtime) = (options.started_kmsg, options.started_realtime);
    builtin(
        "kernel/kmsg-during.txt",
        move |_| run(ring, realtime),
        Profile::Minimal,
        "Kernel messages logged while the collection ran: how the host reacted to it, not the cause.",
    )
    .gate(Gate::KernelLog)
    // The journal child has its own limit; the guard waits longer, so a hung journalctl is reported
    // as such and does not open the host group.
    .timeout(kmsg::source_timeout(None))
}

/// The Linux table for `options` and the tools installed on the host, in order, before profile
/// filtering. The xpu-smi views follow it ([`crate::sources::xpu_smi_views`]).
///
/// What a row goes through ([`Touch`]) decides whether an unhealthy GPU blocks it: the sources
/// that read through the driver of one GPU are tagged with it, and the ones that open every GPU
/// (the tools that use a render node, Level Zero, OpenCL, the client lists that read `fdinfo`,
/// xpu-smi, the probe, the management engine attributes of `system/platform-devices.txt`) with all
/// of them. Untagged on purpose: the power state, links, BARs, IOMMU
/// and `pci/` rows read PCI attributes the PCI core serves without the driver; `dumps/<dev>/`
/// (the devcoredump and the i915 error state) are buffers the driver already saved, not hardware;
/// `system/igsc.txt` talks to the management engine, not the GT; `system/display-session.txt`
/// only lists DRM clients from the software file list of `drm_debugfs.c` (`drm_clients_info`).
pub fn table(options: &SourceOptions, tools: &Tools) -> Vec<Source> {
    let mut all = system_sources(tools);
    all.extend(placement_sources(options));
    all.extend(kernel_sources(options));
    all.extend(device_sources(options));
    all.extend(late_host_sources(options, tools));
    all.extend(process_sources(options));
    all.extend(pci_sources(options));
    all.extend(packages::package_sources(tools));
    all.extend(tool_sources(options, tools));
    all
}
