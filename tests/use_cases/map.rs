// SPDX-License-Identifier: MIT
//! The use-case map: what the GPU is used for, the layers of the stack each use needs, who owns
//! each layer and where to report a problem with it, the commands that check it by hand and the
//! bundle entries that record it.
//!
//! [`doc_section`] renders the map into `docs/use-cases.md`, which the tests keep equal to it.
//! Entry patterns are bundle paths where `<dev>`, `<pid>` and the other `<...>` placeholders and
//! `*` stand for any part of one path segment, and ` | ` separates alternatives of which a bundle
//! has at most one (the package list of the host's package manager). In check commands, `<bdf>` is
//! the GPU's PCI address, `<n>` its DRM card number and `<pid>` a process id.

use std::fmt::Write as _;

/// The operating systems the tool collects on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Windows,
}

impl Platform {
    /// The name used in the document.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Platform::Linux => "Linux",
            Platform::Windows => "Windows",
        }
    }
}

/// One value for each platform.
#[derive(Debug, Clone, Copy)]
pub struct PerPlatform<T> {
    pub linux: T,
    pub windows: T,
}

impl<T: Copy> PerPlatform<T> {
    /// The value for `platform`.
    #[must_use]
    pub const fn on(&self, platform: Platform) -> T {
        match platform {
            Platform::Linux => self.linux,
            Platform::Windows => self.windows,
        }
    }
}

/// Who owns a layer: a project or vendor, its home page when it is developed in the open, and
/// where to report a problem.
#[derive(Debug, Clone, Copy)]
pub struct Project {
    pub name: &'static str,
    /// Empty when there is no public project page.
    pub url: &'static str,
    /// An issue tracker or forum (`https:`), a mailing list (`mailto:`) or, without either, how
    /// to reach the owner.
    pub report: &'static str,
}

/// One layer of the stack a use case needs.
#[derive(Debug, Clone, Copy)]
pub struct Layer {
    pub name: &'static str,
    pub projects: &'static [Project],
    /// Commands that check the layer by hand; empty exactly where `entries` is.
    pub checks: PerPlatform<&'static [&'static str]>,
    /// The bundle entries that record the layer; empty where the layer is not part of the stack on
    /// that platform.
    pub entries: PerPlatform<&'static [&'static str]>,
}

/// One use of the GPU.
#[derive(Debug, Clone, Copy)]
pub struct UseCase {
    pub name: &'static str,
    pub layers: &'static [Layer],
    /// What this version does not check yet, per platform.
    pub unchecked: PerPlatform<&'static [&'static str]>,
}

const fn project(name: &'static str, url: &'static str, report: &'static str) -> Project {
    Project { name, url, report }
}

const fn both(items: &'static [&'static str]) -> PerPlatform<&'static [&'static str]> {
    PerPlatform { linux: items, windows: items }
}

const fn linux_only(items: &'static [&'static str]) -> PerPlatform<&'static [&'static str]> {
    PerPlatform { linux: items, windows: &[] }
}

const fn windows_only(items: &'static [&'static str]) -> PerPlatform<&'static [&'static str]> {
    PerPlatform { linux: &[], windows: items }
}

/// The package list of whichever package manager the host has.
const PACKAGE_LISTS: &str = "packages/dpkg.txt | packages/rpm.txt | packages/pacman.txt";

const BOARD: Project = project("the board or system vendor's firmware", "", "the vendor's support");
const DISTRIBUTION: Project =
    project("the distribution (udev rules, groups, LSM policy)", "", "the distribution's bug tracker");
const LINUX_FIRMWARE: Project = project(
    "linux-firmware",
    "https://gitlab.com/kernel-firmware/linux-firmware",
    "mailto:linux-firmware@kernel.org",
);
const IGSC: Project =
    project("igsc", "https://github.com/intel/igsc", "https://github.com/intel/igsc/issues");
const XE: Project = project(
    "drm/xe",
    "https://gitlab.freedesktop.org/drm/xe/kernel",
    "https://gitlab.freedesktop.org/drm/xe/kernel/-/issues",
);
const I915: Project = project(
    "drm/i915",
    "https://gitlab.freedesktop.org/drm/i915/kernel",
    "https://gitlab.freedesktop.org/drm/i915/kernel/-/issues",
);
const PLATFORM_DRIVERS: Project = project(
    "the kernel's platform drivers (intel_vsec, intel_pmt)",
    "",
    "mailto:platform-driver-x86@vger.kernel.org",
);
const WINDOWS_DRIVER: Project =
    project("Intel graphics driver for Windows", "", "https://community.intel.com/t5/Graphics/bd-p/graphics");
const WINDOWS: Project = project("Windows", "", "Microsoft, through the Feedback Hub");
const COMPUTE_RUNTIME: Project = project(
    "compute-runtime",
    "https://github.com/intel/compute-runtime",
    "https://github.com/intel/compute-runtime/issues",
);
const IGC: Project = project(
    "intel-graphics-compiler",
    "https://github.com/intel/intel-graphics-compiler",
    "https://github.com/intel/intel-graphics-compiler/issues",
);
const LEVEL_ZERO: Project = project(
    "level-zero",
    "https://github.com/oneapi-src/level-zero",
    "https://github.com/oneapi-src/level-zero/issues",
);
const OCL_ICD: Project =
    project("ocl-icd", "https://github.com/OCL-dev/ocl-icd", "https://github.com/OCL-dev/ocl-icd/issues");
const KHRONOS_OCL_ICD: Project = project(
    "OpenCL-ICD-Loader",
    "https://github.com/KhronosGroup/OpenCL-ICD-Loader",
    "https://github.com/KhronosGroup/OpenCL-ICD-Loader/issues",
);
const DPCPP: Project =
    project("intel/llvm (DPC++)", "https://github.com/intel/llvm", "https://github.com/intel/llvm/issues");
const PTI: Project = project(
    "pti-gpu (unitrace)",
    "https://github.com/intel/pti-gpu",
    "https://github.com/intel/pti-gpu/issues",
);
const METRICS_DISCOVERY: Project = project(
    "metrics-discovery",
    "https://github.com/intel/metrics-discovery",
    "https://github.com/intel/metrics-discovery/issues",
);
const METRICS_LIBRARY: Project = project(
    "metrics-library",
    "https://github.com/intel/metrics-library",
    "https://github.com/intel/metrics-library/issues",
);
const LIBVA: Project =
    project("libva", "https://github.com/intel/libva", "https://github.com/intel/libva/issues");
const MEDIA_DRIVER: Project = project(
    "media-driver",
    "https://github.com/intel/media-driver",
    "https://github.com/intel/media-driver/issues",
);
const GMMLIB: Project =
    project("gmmlib", "https://github.com/intel/gmmlib", "https://github.com/intel/gmmlib/issues");
const LIBVPL: Project =
    project("libvpl", "https://github.com/intel/libvpl", "https://github.com/intel/libvpl/issues");
const VPL_RUNTIME: Project = project(
    "vpl-gpu-rt",
    "https://github.com/intel/vpl-gpu-rt",
    "https://github.com/intel/vpl-gpu-rt/issues",
);
const MESA: Project = project(
    "Mesa",
    "https://gitlab.freedesktop.org/mesa/mesa",
    "https://gitlab.freedesktop.org/mesa/mesa/-/issues",
);
const VULKAN_LOADER: Project = project(
    "Vulkan-Loader",
    "https://github.com/KhronosGroup/Vulkan-Loader",
    "https://github.com/KhronosGroup/Vulkan-Loader/issues",
);
const XPUMANAGER: Project = project(
    "xpumanager (xpu-smi)",
    "https://github.com/intel/xpumanager",
    "https://github.com/intel/xpumanager/issues",
);
const IGT: Project = project(
    "igt-gpu-tools",
    "https://gitlab.freedesktop.org/drm/igt-gpu-tools",
    "https://gitlab.freedesktop.org/drm/igt-gpu-tools/-/issues",
);
const WSL: Project =
    project("WSL", "https://github.com/microsoft/WSL", "https://github.com/microsoft/WSL/issues");
const CRASHED_LIBRARY: Project =
    project("the library at the top of the backtrace", "", "that library's project, from the rows above");
const ISOLATION_VENDOR: Project =
    project("the container runtime or hypervisor", "", "its vendor or the distribution");
const COMPOSITOR_PROJECT: Project =
    project("the compositor or X server", "", "the compositor's or desktop's bug tracker");

const PLATFORM_LINK: Layer = Layer {
    name: "PCIe link, BARs and platform firmware",
    projects: &[BOARD],
    checks: PerPlatform {
        linux: &["sudo lspci -vvv -s <bdf>", "sudo dmidecode -t bios -t system"],
        windows: &[
            "Get-PnpDevice -Class Display -PresentOnly | Get-PnpDeviceProperty -KeyName \
             DEVPKEY_PciDevice_CurrentLinkSpeed, DEVPKEY_PciDevice_CurrentLinkWidth",
            "powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS",
        ],
    },
    entries: PerPlatform {
        linux: &[
            "system/dmi.txt",
            "pci/lspci-tree.txt",
            "pci/<dev>/link-chain.txt",
            "pci/<dev>/lspci-vvv-*",
            "devices/<dev>/bars.txt",
            "devices/<dev>/iommu.txt",
            "devices/<dev>/power.txt",
        ],
        windows: &["system/systeminfo.txt", "devices/pcie-link.txt", "system/power-pcie.txt"],
    },
};

const GPU_FIRMWARE: Layer = Layer {
    name: "GPU firmware (GuC, HuC, GSC, DMC)",
    projects: &[LINUX_FIRMWARE, IGSC],
    checks: linux_only(&[
        "modinfo -F firmware xe",
        "sudo dmesg | grep -iE 'guc|huc|gsc|dmc'",
        "sudo cat /sys/kernel/debug/dri/<n>/gt0/uc/guc_info",
        "sudo igsc fw version",
    ]),
    entries: linux_only(&[
        "kernel/firmware.txt",
        "kernel/kmsg.txt",
        "system/igsc.txt",
        "devices/<dev>/debugfs/",
    ]),
};

const KERNEL_DRIVER: Layer = Layer {
    name: "Kernel driver (xe or i915)",
    projects: &[XE, I915],
    checks: linux_only(&["modinfo xe", "sudo dmesg --level=err,warn", "cat /proc/sys/kernel/tainted"]),
    entries: linux_only(&[
        "kernel/modinfo-xe.txt",
        "kernel/modinfo-i915.txt",
        "kernel/modprobe-config.txt",
        "kernel/config.txt",
        "kernel/xe-parameters/",
        "kernel/kmsg.txt",
        "kernel/kmsg-prev-boot.txt",
        "system/state.txt",
        "devices/<dev>/links.txt",
        "devices/<dev>/sysfs/",
    ]),
};

const DRIVER_PACKAGE: Layer = Layer {
    name: "Driver package (kernel and user mode)",
    projects: &[WINDOWS_DRIVER],
    checks: windows_only(&[
        "pnputil /enum-devices /class Display /drivers",
        "pnputil /enum-drivers /class Display",
    ]),
    entries: windows_only(&[
        "devices/pnputil-devices.txt",
        "devices/pnputil-drivers.txt",
        "system/wmi-display-drivers.txt",
        "packages/driverquery.csv",
        "packages/umd-versions.txt",
        "packages/intel-software.txt",
        "kernel/system-events.txt",
        "kernel/setupapi.dev.log",
    ]),
};

const DEVICE_ACCESS: Layer = Layer {
    name: "Device nodes and access rights",
    projects: &[DISTRIBUTION],
    checks: PerPlatform {
        linux: &["ls -l /dev/dri /dev/dri/by-path", "id"],
        windows: &["whoami /groups /priv"],
    },
    entries: PerPlatform {
        linux: &["system/dev-dri.txt", "system/id.txt", "system/security.txt", "system/selinux-denials.txt"],
        windows: &["system/id.txt"],
    },
};

const NEO: Layer = Layer {
    name: "Compute runtime (NEO), Level Zero driver",
    projects: &[COMPUTE_RUNTIME],
    checks: PerPlatform {
        linux: &["ocloc --version", "ONEAPI_DEVICE_SELECTOR=level_zero:gpu sycl-ls"],
        windows: &["ocloc --version", "$env:ONEAPI_DEVICE_SELECTOR = 'level_zero:gpu'; sycl-ls"],
    },
    entries: PerPlatform {
        linux: &[
            "tools/level-zero.txt",
            "system/gpu-runtime.txt",
            PACKAGE_LISTS,
            "system/env.txt",
            "system/umd-config.txt",
            "devices/probe.txt",
        ],
        windows: &[
            "tools/level-zero.txt",
            "packages/umd-versions.txt",
            "tools/ocloc-version.txt",
            "devices/intel-igfx-registry-machine.txt",
            "devices/intel-igfx-registry-user.txt",
            "system/env.txt",
        ],
    },
};

const NEO_OPENCL: Layer = Layer {
    name: "Compute runtime (NEO), OpenCL driver",
    projects: &[COMPUTE_RUNTIME],
    checks: PerPlatform {
        linux: &["clinfo -l", "clinfo"],
        windows: &["ocloc --version", "Get-ItemProperty HKLM:\\SOFTWARE\\Khronos\\OpenCL\\Vendors"],
    },
    entries: PerPlatform {
        linux: &[
            "tools/clinfo-list.txt",
            "tools/clinfo.txt",
            "tools/clinfo-limits.txt",
            "tools/opencl-build.txt",
            "system/gpu-runtime.txt",
        ],
        windows: &[
            "tools/opencl.txt",
            "tools/opencl-build.txt",
            "devices/khronos-icd.txt",
            "packages/umd-versions.txt",
        ],
    },
};

const COMPILER: Layer = Layer {
    name: "Graphics compiler (IGC)",
    projects: &[IGC],
    checks: PerPlatform {
        linux: &[
            "ocloc compile -file kernel.cl -device <device id> -out_dir out",
            "ldconfig -N -v 2>/dev/null | grep -E 'libigc|libigdfcl'",
        ],
        windows: &[
            "ocloc compile -file kernel.cl -device <device id> -out_dir out",
            "Get-ChildItem $env:SystemRoot\\System32\\DriverStore\\FileRepository\\iigd*\\igc64.dll | \
             ForEach-Object VersionInfo",
        ],
    },
    entries: PerPlatform {
        linux: &[
            "tools/level-zero-build.txt",
            "tools/opencl-build.txt",
            "system/gpu-runtime.txt",
            "system/ldconfig.txt",
            PACKAGE_LISTS,
        ],
        windows: &[
            "tools/level-zero-build.txt",
            "tools/opencl-build.txt",
            "packages/umd-versions.txt",
            "tools/ocloc-version.txt",
        ],
    },
};

const L0_LOADER: Layer = Layer {
    name: "Level Zero loader",
    projects: &[LEVEL_ZERO],
    checks: PerPlatform {
        linux: &["ldconfig -N -v 2>/dev/null | grep -E 'libze_(loader|intel_gpu)'", "xpu-smi --version"],
        windows: &["(Get-Item $env:SystemRoot\\System32\\ze_loader.dll).VersionInfo", "xpu-smi --version"],
    },
    entries: PerPlatform {
        linux: &["tools/level-zero.txt", "system/ldconfig.txt", "xpu-smi/version.txt"],
        windows: &[
            "tools/level-zero.txt",
            "devices/khronos-icd.txt",
            "packages/umd-versions.txt",
            "xpu-smi/version.txt",
        ],
    },
};

const OPENCL_LOADER: Layer = Layer {
    name: "OpenCL ICD loader",
    projects: &[OCL_ICD, KHRONOS_OCL_ICD],
    checks: PerPlatform {
        linux: &["ls -l /etc/OpenCL/vendors", "ldconfig -N -v 2>/dev/null | grep libOpenCL"],
        windows: &[
            "Get-ItemProperty HKLM:\\SOFTWARE\\Khronos\\OpenCL\\Vendors",
            "(Get-Item $env:SystemRoot\\System32\\OpenCL.dll).VersionInfo",
        ],
    },
    entries: PerPlatform {
        linux: &["system/icd.txt", "system/ldconfig.txt"],
        windows: &["tools/opencl.txt", "devices/khronos-icd.txt", "packages/umd-versions.txt"],
    },
};

const SYCL_RUNTIME: Layer = Layer {
    name: "SYCL runtime and Unified Runtime",
    projects: &[DPCPP],
    checks: PerPlatform {
        linux: &["sycl-ls --verbose", "SYCL_UR_TRACE=1 sycl-ls", "icpx --version"],
        windows: &["sycl-ls --verbose", "$env:SYCL_UR_TRACE = 1; sycl-ls"],
    },
    entries: PerPlatform {
        linux: &[
            "tools/sycl-ls.txt",
            "tools/sycl-ls-trace.txt",
            "tools/icpx-version.txt",
            "system/ldconfig.txt",
            "system/gpu-runtime.txt",
        ],
        windows: &["tools/sycl-ls.txt", "tools/sycl-ls-trace.txt"],
    },
};

const OBSERVATION_ACCESS: Layer = Layer {
    name: "Access to the observation interface (observation_paranoid, perf_stream_paranoid)",
    projects: &[XE, I915, DISTRIBUTION],
    checks: linux_only(&["sysctl dev.xe.observation_paranoid dev.i915.perf_stream_paranoid", "id"]),
    entries: linux_only(&[
        "tools/level-zero-metrics.txt",
        "system/security.txt",
        "system/id.txt",
        "system/dev-dri.txt",
    ]),
};

const MDAPI: Layer = Layer {
    name: "Metrics Discovery (MDAPI)",
    projects: &[METRICS_DISCOVERY],
    checks: PerPlatform {
        linux: &["ldconfig -N -v 2>/dev/null | grep libigdmd"],
        windows: &[
            "Get-ChildItem $env:SystemRoot\\System32\\DriverStore\\FileRepository\\iigd*\\igdmd64.dll | \
             ForEach-Object VersionInfo",
        ],
    },
    entries: PerPlatform {
        linux: &[
            "tools/level-zero-metrics.txt",
            "system/gpu-runtime.txt",
            "system/ldconfig.txt",
            PACKAGE_LISTS,
        ],
        windows: &["tools/level-zero-metrics.txt", "packages/umd-versions.txt"],
    },
};

const METRICS_LIB: Layer = Layer {
    name: "Metrics Library",
    projects: &[METRICS_LIBRARY],
    checks: PerPlatform {
        linux: &["ldconfig -N -v 2>/dev/null | grep libigdml"],
        windows: &[
            "Get-ChildItem $env:SystemRoot\\System32\\DriverStore\\FileRepository\\iigd*\\igdml64.dll | \
             ForEach-Object VersionInfo",
        ],
    },
    entries: PerPlatform {
        linux: &["system/gpu-runtime.txt", "system/ldconfig.txt", PACKAGE_LISTS],
        windows: &["packages/umd-versions.txt"],
    },
};

const L0_METRICS: Layer = Layer {
    name: "Level Zero metrics (zet) in the compute runtime",
    projects: &[COMPUTE_RUNTIME],
    checks: both(&["unitrace --metric-list"]),
    entries: PerPlatform {
        linux: &["tools/level-zero-metrics.txt", "system/env.txt"],
        windows: &["tools/level-zero-metrics.txt", "system/env.txt"],
    },
};

const VA_API: Layer = Layer {
    name: "VA-API (libva)",
    projects: &[LIBVA],
    checks: linux_only(&["vainfo --display drm", "ldconfig -N -v 2>/dev/null | grep libva"]),
    entries: linux_only(&["tools/vainfo.txt", "system/ldconfig.txt", PACKAGE_LISTS]),
};

const MEDIA: Layer = Layer {
    name: "Media driver (iHD)",
    projects: &[MEDIA_DRIVER],
    checks: linux_only(&["LIBVA_DRIVER_NAME=iHD vainfo --display drm"]),
    entries: linux_only(&["tools/vainfo.txt", PACKAGE_LISTS]),
};

const MEMORY_MANAGER: Layer = Layer {
    name: "Graphics memory manager (gmmlib)",
    projects: &[GMMLIB],
    checks: linux_only(&["ldconfig -N -v 2>/dev/null | grep libigdgmm"]),
    entries: linux_only(&["system/ldconfig.txt", PACKAGE_LISTS]),
};

const VPL: Layer = Layer {
    name: "VPL dispatcher and GPU runtime",
    projects: &[LIBVPL, VPL_RUNTIME],
    checks: PerPlatform {
        linux: &["vpl-inspect -b", "ldconfig -N -v 2>/dev/null | grep -E 'libvpl|libmfx-gen'"],
        windows: &[
            "vpl-inspect -b",
            "Get-ChildItem $env:SystemRoot\\System32\\DriverStore\\FileRepository\\iigd*\\libmfx*.dll | \
             ForEach-Object VersionInfo",
        ],
    },
    entries: PerPlatform {
        linux: &["tools/vpl-inspect.txt", "tools/vpl-inspect-caps.txt", "system/ldconfig.txt", PACKAGE_LISTS],
        windows: &["tools/vpl-inspect.txt", "tools/vpl-inspect-caps.txt", "packages/umd-versions.txt"],
    },
};

const MESA_DRIVERS: Layer = Layer {
    name: "Mesa drivers (iris, ANV)",
    projects: &[MESA],
    checks: linux_only(&["vulkaninfo --summary", "eglinfo -B"]),
    entries: linux_only(&[
        "tools/vulkaninfo.txt",
        "tools/eglinfo.txt",
        "system/icd.txt",
        "system/umd-config.txt",
        PACKAGE_LISTS,
    ]),
};

const VULKAN: Layer = Layer {
    name: "Vulkan loader",
    projects: &[VULKAN_LOADER],
    checks: PerPlatform {
        linux: &["vulkaninfo --summary", "ls -l /usr/share/vulkan/icd.d /etc/vulkan/icd.d"],
        windows: &["vulkaninfo --summary"],
    },
    entries: PerPlatform {
        linux: &["tools/vulkaninfo.txt", "system/icd.txt"],
        windows: &["tools/vulkaninfo.txt", "devices/khronos-icd.txt"],
    },
};

const DIRECTX: Layer = Layer {
    name: "DirectX and GPU selection",
    projects: &[WINDOWS],
    checks: windows_only(&["dxdiag /t dxdiag.txt", "reg query HKLM\\SOFTWARE\\Microsoft\\DirectX /s"]),
    entries: windows_only(&[
        "devices/directx-registry.txt",
        "devices/gpu-preference-registry.txt",
        "tools/dxdiag/",
    ]),
};

const KMS: Layer = Layer {
    name: "Display in the kernel driver (KMS)",
    projects: &[XE, I915],
    checks: linux_only(&[
        "grep . /sys/class/drm/card<n>-*/status",
        "sudo cat /sys/kernel/debug/dri/<n>/i915_display_info",
    ]),
    entries: linux_only(&["devices/<dev>/display.txt", "devices/<dev>/debugfs/"]),
};

const COMPOSITOR: Layer = Layer {
    name: "Monitors and the window manager",
    projects: &[COMPOSITOR_PROJECT, WINDOWS],
    checks: PerPlatform {
        linux: &[
            "loginctl show-session <id> -p Type -p Desktop -p State",
            "sudo cat /sys/kernel/debug/dri/<n>/clients",
        ],
        windows: &[
            "Get-CimInstance -Namespace root\\wmi -ClassName WmiMonitorConnectionParams",
            "reg query HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm",
        ],
    },
    entries: PerPlatform {
        linux: &["system/display-session.txt", "devices/<dev>/display.txt"],
        windows: &["system/monitors.txt", "kernel/dwm-registry.txt", "kernel/graphics-channel-events.txt"],
    },
};

const XPU_SMI: Layer = Layer {
    name: "xpu-smi",
    projects: &[XPUMANAGER],
    checks: PerPlatform {
        linux: &["xpu-smi discovery", "xpu-smi stats -d <bdf>", "xpu-smi health -d <bdf>"],
        windows: &["xpu-smi discovery", "xpu-smi stats -d <bdf>"],
    },
    entries: PerPlatform {
        linux: &[
            "xpu-smi/discovery.json",
            "xpu-smi/<dev>/stats.json",
            "xpu-smi/<dev>/health.json",
            "xpu-smi/<dev>/config.txt",
            "xpu-smi/<dev>/samples.csv",
        ],
        windows: &[
            "xpu-smi/discovery.json",
            "xpu-smi/<dev>/stats.json",
            "xpu-smi/<dev>/config.txt",
            "xpu-smi/<dev>/samples.csv",
        ],
    },
};

const SYSMAN: Layer = Layer {
    name: "Level Zero Sysman in the compute runtime",
    projects: &[COMPUTE_RUNTIME],
    checks: both(&["xpu-smi discovery -d <bdf>"]),
    entries: both(&["tools/level-zero.txt"]),
};

const KERNEL_TELEMETRY: Layer = Layer {
    name: "hwmon and platform telemetry",
    projects: &[XE, PLATFORM_DRIVERS],
    checks: linux_only(&["sensors", "ls /sys/class/intel_pmt"]),
    entries: linux_only(&["devices/<dev>/sysfs/", "system/power.txt", "system/platform-devices.txt"]),
};

const GPU_TOP: Layer = Layer {
    name: "intel_gpu_top",
    projects: &[IGT],
    checks: linux_only(&["intel_gpu_top -L", "sudo gputop"]),
    entries: linux_only(&["tools/intel_gpu_top.txt"]),
};

const PERF_COUNTERS: Layer = Layer {
    name: "GPU performance counters",
    projects: &[XE, I915, WINDOWS],
    checks: PerPlatform {
        linux: &[
            "grep . /sys/class/drm/card<n>/gt/gt0/{rps_act_freq_mhz,rc6_residency_ms,throttle_reason_*}",
            "sudo grep drm- /proc/<pid>/fdinfo/<fd>",
        ],
        windows: &["Get-Counter '\\GPU Engine(*)\\Utilization Percentage'"],
    },
    entries: PerPlatform {
        linux: &["system/gpu-activity.txt", "system/drm-clients.txt"],
        windows: &["system/gpu-counters.txt"],
    },
};

const DRIVER_ERRORS: Layer = Layer {
    name: "Error capture in the kernel driver (devcoredump, drm-ras)",
    projects: &[XE, I915],
    checks: linux_only(&[
        "ls /sys/class/devcoredump",
        "sudo cat /sys/class/drm/card<n>/device/devcoredump/data",
    ]),
    entries: linux_only(&[
        "dumps/<dev>/",
        "devices/<dev>/ras-counters.json",
        "kernel/kmsg.txt",
        "kernel/kmsg-prev-boot.txt",
        "kernel/gpu-history.txt",
        "timeline.txt",
    ]),
};

const KERNEL_REPORTS: Layer = Layer {
    name: "Live kernel reports, bugchecks and TDRs",
    projects: &[WINDOWS, WINDOWS_DRIVER],
    checks: windows_only(&[
        "Get-ChildItem $env:SystemRoot\\LiveKernelReports -Recurse",
        "Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Display'} -MaxEvents 50",
    ]),
    entries: windows_only(&[
        "dumps/wer-kernel-reports.txt",
        "dumps/listings.txt",
        "kernel/system-events.txt",
        "kernel/crashcontrol-registry.txt",
        "timeline.txt",
    ]),
};

const FIRMWARE_CRASHLOG: Layer = Layer {
    name: "Firmware crash logs",
    projects: &[PLATFORM_DRIVERS, XPUMANAGER],
    checks: linux_only(&[
        "ls /sys/class/intel_pmt",
        "sudo xpu-smi crashlog --extract -d <bdf> --output . --decode",
    ]),
    entries: linux_only(&[
        "dumps/<dev>/pmt-crashlog*.txt",
        "dumps/<dev>/pmt-crashlog*.bin",
        "xpu-smi/<dev>/crashlog/",
    ]),
};

const RAS: Layer = Layer {
    name: "RAS error records",
    projects: &[XPUMANAGER],
    checks: PerPlatform {
        linux: &[
            "sudo xpu-smi raslog -f raslog.cper -j",
            "xpu-smi --query-gpu=ras.reset,ras.driver.errors --id=<bdf> --format=csv",
        ],
        windows: &["xpu-smi --query-gpu=ras.reset,ras.driver.errors --id=<bdf> --format=csv"],
    },
    entries: PerPlatform {
        linux: &["xpu-smi/raslog/", "xpu-smi/<dev>/ras-counters.csv"],
        windows: &["xpu-smi/<dev>/ras-counters.csv"],
    },
};

const PCIE_ERRORS: Layer = Layer {
    name: "PCIe errors (AER)",
    projects: &[BOARD],
    checks: PerPlatform {
        linux: &["sudo lspci -vvv -s <bdf>", "sudo dmesg | grep -iE 'aer|pcieport'"],
        windows: &[
            "Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-WHEA-Logger'} \
             -MaxEvents 50",
        ],
    },
    entries: PerPlatform {
        linux: &["pci/<dev>/link-chain.txt", "pci/<dev>/lspci-vvv-*", "kernel/kmsg.txt"],
        windows: &["kernel/system-events.txt"],
    },
};

const USER_CRASHES: Layer = Layer {
    name: "Crashes in the user-mode libraries",
    projects: &[CRASHED_LIBRARY],
    checks: PerPlatform {
        linux: &["coredumpctl list", "coredumpctl info <pid>"],
        windows: &[
            "Get-WinEvent -FilterHashtable @{LogName='Application'; Id=1000} -MaxEvents 50",
            "reg query \"HKLM\\SOFTWARE\\Microsoft\\Windows\\Windows Error Reporting\\LocalDumps\"",
        ],
    },
    entries: PerPlatform {
        linux: &["tools/coredumpctl.txt", "tools/coredump-*.txt"],
        windows: &[
            "dumps/user-crashdumps.txt",
            "kernel/application-events.txt",
            "kernel/localdumps-registry.txt",
        ],
    },
};

const TRACE: Layer = Layer {
    name: "Driver trace (--trace)",
    projects: &[XE, I915, WINDOWS_DRIVER],
    checks: PerPlatform {
        linux: &["sudo xe-bug-report --trace 30"],
        windows: &["xe-bug-report --trace 30 (elevated)"],
    },
    entries: PerPlatform {
        linux: &["tools/gpu-trace.txt", "tools/gpu-trace.dat"],
        windows: &["tools/gpu-trace.txt", "tools/gpu-trace.etl"],
    },
};

const GUC: Layer = Layer {
    name: "GuC scheduling and its log",
    projects: &[XE, I915],
    checks: linux_only(&[
        "sudo cat /sys/kernel/debug/dri/<n>/gt0/uc/guc_log",
        "sudo cat /sys/module/drm/parameters/debug",
    ]),
    entries: linux_only(&["devices/<dev>/guc-log/", "devices/<dev>/debugfs/", "kernel/drm-debug.txt"]),
};

const HANG_DETECTION: Layer = Layer {
    name: "Hang detection and recovery (TDR)",
    projects: &[WINDOWS],
    checks: windows_only(&["reg query HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers"]),
    entries: windows_only(&["kernel/graphicsdrivers-registry.txt", "dumps/wer-kernel-reports.txt"]),
};

const GPU_WORK: Layer = Layer {
    name: "Work completion and GPU clients",
    projects: &[COMPUTE_RUNTIME, XE, I915, WINDOWS],
    checks: PerPlatform {
        linux: &["xe-bug-report --minimal --probe", "sudo grep -s drm-engine /proc/*/fdinfo/*"],
        windows: &["Get-Counter '\\GPU Engine(*)\\Utilization Percentage'"],
    },
    entries: PerPlatform {
        linux: &["devices/probe.txt", "system/drm-clients.txt", "processes/<pid>/"],
        windows: &["system/gpu-counters.txt"],
    },
};

const APP_TRACER: Layer = Layer {
    name: "Application tracer",
    projects: &[PTI],
    checks: both(&["unitrace --version"]),
    entries: both(&["tools/unitrace-version.txt"]),
};

const SRIOV: Layer = Layer {
    name: "SR-IOV in the kernel driver",
    projects: &[XE],
    checks: linux_only(&["grep -s . /sys/bus/pci/devices/<bdf>/sriov_*"]),
    entries: linux_only(&["devices/<dev>/links.txt", "devices/<dev>/sysfs/"]),
};

const ISOLATION: Layer = Layer {
    name: "Containers, virtual machines and isolation",
    projects: &[ISOLATION_VENDOR, WINDOWS],
    checks: PerPlatform {
        linux: &["systemd-detect-virt", "cat /proc/1/cgroup"],
        windows: &[
            "Get-CimInstance -Namespace root\\Microsoft\\Windows\\DeviceGuard -ClassName Win32_DeviceGuard",
        ],
    },
    entries: PerPlatform {
        linux: &["system/container.txt", "system/virt.txt", "system/virt-container.txt"],
        windows: &["system/isolation.txt"],
    },
};

const WSL_GPU: Layer = Layer {
    name: "The WSL GPU path (/dev/dxg)",
    projects: &[WSL],
    checks: PerPlatform {
        linux: &["ls -l /dev/dxg /usr/lib/wsl/lib"],
        windows: &["wsl --version", "wsl --list --verbose"],
    },
    entries: both(&["system/wsl.txt"]),
};

const NOTHING: &[&str] = &[];

/// The map, base layers first: every use case also needs the layers of the first one.
pub const USE_CASES: &[UseCase] = &[
    UseCase {
        name: "Device and kernel driver",
        layers: &[PLATFORM_LINK, GPU_FIRMWARE, KERNEL_DRIVER, DRIVER_PACKAGE, DEVICE_ACCESS],
        unchecked: both(NOTHING),
    },
    UseCase { name: "Level Zero compute", layers: &[NEO, COMPILER, L0_LOADER], unchecked: both(NOTHING) },
    UseCase { name: "OpenCL", layers: &[NEO_OPENCL, COMPILER, OPENCL_LOADER], unchecked: both(NOTHING) },
    UseCase { name: "SYCL and oneAPI", layers: &[SYCL_RUNTIME, NEO, L0_LOADER], unchecked: both(NOTHING) },
    UseCase {
        name: "GPU metrics",
        layers: &[OBSERVATION_ACCESS, MDAPI, METRICS_LIB, L0_METRICS],
        unchecked: both(NOTHING),
    },
    UseCase { name: "Media", layers: &[VA_API, MEDIA, MEMORY_MANAGER, VPL], unchecked: both(NOTHING) },
    UseCase { name: "3D graphics", layers: &[MESA_DRIVERS, VULKAN, DIRECTX], unchecked: both(NOTHING) },
    UseCase { name: "Display", layers: &[KMS, COMPOSITOR], unchecked: both(NOTHING) },
    UseCase {
        name: "Telemetry and management",
        layers: &[XPU_SMI, SYSMAN, KERNEL_TELEMETRY, GPU_TOP, PERF_COUNTERS],
        unchecked: both(NOTHING),
    },
    UseCase {
        name: "Errors and crashes",
        layers: &[DRIVER_ERRORS, KERNEL_REPORTS, FIRMWARE_CRASHLOG, RAS, PCIE_ERRORS, USER_CRASHES],
        unchecked: both(NOTHING),
    },
    UseCase {
        name: "Hangs and performance",
        layers: &[TRACE, GUC, HANG_DETECTION, GPU_WORK, APP_TRACER],
        unchecked: both(NOTHING),
    },
    UseCase { name: "Virtualisation", layers: &[SRIOV, ISOLATION, WSL_GPU], unchecked: both(NOTHING) },
];

/// Whether bundle path `path` matches entry pattern `pattern` (one alternative, no ` | `): `*` and
/// a `<...>` placeholder match any run of characters without `/`.
#[must_use]
pub fn matches(pattern: &str, path: &str) -> bool {
    fn glob(pattern: &[u8], path: &[u8]) -> bool {
        match pattern.split_first() {
            None => path.is_empty(),
            Some((b'*', rest)) => wild(rest, path),
            Some((b'<', rest)) if let Some(end) = rest.iter().position(|&c| c == b'>') => {
                wild(&rest[end + 1..], path)
            }
            Some((&c, rest)) => path.first() == Some(&c) && glob(rest, &path[1..]),
        }
    }
    fn wild(rest: &[u8], path: &[u8]) -> bool {
        let segment = path.iter().position(|&c| c == b'/').unwrap_or(path.len());
        (0..=segment).any(|skip| glob(rest, &path[skip..]))
    }
    glob(pattern.as_bytes(), path.as_bytes())
}

/// The alternatives of an entry pattern.
pub fn alternatives(entry: &str) -> impl Iterator<Item = &str> {
    entry.split(" | ")
}

/// Text for a Markdown table cell: `|` escaped, as it would end the cell even inside backticks.
fn table_text(text: &str) -> String {
    text.replace('|', "\\|")
}

/// An entry pattern in the document: each alternative in backticks, joined by "or".
fn doc_entry(entry: &str) -> String {
    alternatives(entry).map(|alt| format!("`{alt}`")).collect::<Vec<_>>().join(" or ")
}

/// Where to report to a project: a linked tracker or list, or the text.
fn doc_report(report: &str) -> String {
    if let Some(address) = report.strip_prefix("mailto:") {
        format!("[{address}]({report})")
    } else if report.starts_with("https://") {
        let label = if report.contains("/issues") { "issues" } else { "forum" };
        format!("[{label}]({report})")
    } else {
        report.to_owned()
    }
}

/// The owner cell of a layer: each project, linked when it has a page, and where to report.
fn doc_owners(projects: &[Project]) -> String {
    let owners = projects.iter().map(|p| {
        let name = if p.url.is_empty() { p.name.to_owned() } else { format!("[{}]({})", p.name, p.url) };
        format!("{name}: {}", doc_report(p.report))
    });
    owners.collect::<Vec<_>>().join("<br>")
}

/// A platform cell of a layer: the check commands, then the bundle entries, or `-`.
fn doc_platform(checks: &[&str], entries: &[&str]) -> String {
    if entries.is_empty() {
        return "-".to_owned();
    }
    let mut lines: Vec<String> = checks.iter().map(|check| format!("`{}`", table_text(check))).collect();
    let files = entries.iter().map(|entry| doc_entry(entry)).collect::<Vec<_>>().join(", ");
    lines.push(format!("bundle: {files}"));
    lines.join("<br>")
}

/// The generated part of `docs/use-cases.md`.
#[must_use]
pub fn doc_section() -> String {
    let mut text = String::new();
    for case in USE_CASES {
        let _ = writeln!(text, "## {}\n", case.name);
        text.push_str("| Layer | Owner and where to report | Linux | Windows |\n|---|---|---|---|\n");
        for layer in case.layers {
            let _ = writeln!(
                text,
                "| {} | {} | {} | {} |",
                layer.name,
                doc_owners(layer.projects),
                doc_platform(layer.checks.linux, layer.entries.linux),
                doc_platform(layer.checks.windows, layer.entries.windows)
            );
        }
        for platform in [Platform::Linux, Platform::Windows] {
            let unchecked = case.unchecked.on(platform);
            if !unchecked.is_empty() {
                let _ = writeln!(text, "\nNot checked yet on {}: {}.", platform.name(), unchecked.join("; "));
            }
        }
        text.push('\n');
    }
    text
}
