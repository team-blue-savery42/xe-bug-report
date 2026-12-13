// SPDX-License-Identifier: MIT
//! The Windows source table and host facts.

pub mod events;
pub mod gpus;
pub mod host;
pub mod listings;
pub mod scripts;
pub mod trace;
pub mod wer;
pub mod wsl;

use std::path::Path;
use std::time::Duration;

use crate::bundle::source::{Gate, GpuDevice, Produced, Profile, Source, SourceOptions, Status};
use crate::bundle::summary::Privilege;
use crate::redact::Context;
use crate::units::Bytes;

const TIMEOUT_30S: Duration = Duration::from_secs(30);
const TIMEOUT_60S: Duration = Duration::from_secs(60);
const TIMEOUT_120S: Duration = Duration::from_secs(120);
/// Wall-clock limit of the user-mode tools that run as one command (all but ocloc).
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);
/// The guard group of the user-mode tools. They load the user-mode driver, so a tool that hangs
/// on a stuck GPU must cost the other tools, not the host rows.
const TOOL_GROUP: &str = "usermode";

/// The optional user-mode tools a row is added for only when they are installed; none ships with
/// Windows. `vulkaninfo` comes with the Vulkan runtime or SDK, `sycl-ls` and `ocloc` with oneAPI,
/// `unitrace` with the profiling tools, `vpl-inspect` with the VPL tools.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserModeTools {
    pub vulkaninfo: bool,
    pub sycl_ls: bool,
    pub ocloc: bool,
    pub unitrace: bool,
    pub vpl_inspect: bool,
}

impl UserModeTools {
    /// Which tools the configuration file or PATH provides.
    #[must_use]
    pub fn detect() -> Self {
        let present = |name: &str| crate::procio::find_in_path(name).is_some();
        Self {
            vulkaninfo: present("vulkaninfo"),
            sycl_ls: present("sycl-ls"),
            ocloc: present("ocloc"),
            unitrace: present("unitrace"),
            vpl_inspect: present("vpl-inspect"),
        }
    }
}

/// A user-mode tool row: the tool time limit and the tool guard group.
fn tool(rel_path: &str, argv: &[&str], why: &'static str) -> Source {
    command(rel_path, argv, Profile::Default, TOOL_TIMEOUT, why).group(TOOL_GROUP)
}

/// The Level Zero rows, as on Linux: the enumeration of drivers, devices and Sysman state, and the
/// metrics check and the compile check, each in a child process of this executable, in the Level
/// Zero guard group.
fn level_zero_rows() -> [Source; 3] {
    use crate::sources::level_zero::{GROUP, build, info, metrics};
    const INFO: &str = "tools/level-zero.txt";
    const METRICS: &str = "tools/level-zero-metrics.txt";
    const BUILD: &str = "tools/level-zero-build.txt";
    [
        Source::builtin(
            INFO,
            Box::new(|_reader| info::level_zero_info(INFO)),
            Profile::Default,
            "Level Zero drivers, devices, IP versions and Sysman state; the loader's driver search log",
        )
        .timeout(info::SOURCE_TIMEOUT)
        .group(GROUP),
        Source::builtin(
            METRICS,
            Box::new(|_reader| metrics::level_zero_metrics(METRICS, &metrics::Access::elevation(elevated()))),
            Profile::Default,
            "Level Zero metric groups, and whether a metric streamer and a query pool open; the runtime's metrics log",
        )
        .timeout(metrics::SOURCE_TIMEOUT)
        .group(GROUP),
        Source::builtin(BUILD, Box::new(|_reader| build::level_zero_build(BUILD)), Profile::Default, "Whether the graphics compiler builds a small kernel for each device: build log, time and native binary size")
            .timeout(build::SOURCE_TIMEOUT)
            .group(GROUP),
    ]
}

/// `tools/ocloc-version.txt`: `ocloc --version` and `ocloc query`, in the tool guard group. The
/// oneAPI ocloc on Windows may reject `--version`; the queries answer either way.
fn ocloc_row() -> Source {
    const REL_PATH: &str = "tools/ocloc-version.txt";
    Source::builtin(
        REL_PATH,
        Box::new(|_reader| {
            vec![Produced {
                rel_path: REL_PATH.to_owned(),
                status: Status::Collected,
                data: crate::sources::ocloc::report().into_bytes(),
                reason: String::new(),
                via: crate::sources::ocloc::via(),
            }]
        }),
        Profile::Default,
        "compute runtime release of the offline compiler",
    )
    .timeout(crate::sources::ocloc::REPORT_TIMEOUT)
    .group(TOOL_GROUP)
}

/// A source that runs a program with the given time limit.
fn command(rel_path: &str, argv: &[&str], profile: Profile, timeout: Duration, why: &'static str) -> Source {
    Source::command(rel_path, argv, profile, why).timeout(timeout)
}

/// A source that runs a PowerShell script with UTF-8 console output.
fn powershell(
    rel_path: &str,
    script: &str,
    profile: Profile,
    timeout: Duration,
    why: &'static str,
) -> Source {
    let argv = gpus::powershell_argv(&format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {script}"));
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    command(rel_path, &refs, profile, timeout, why)
}

/// Whether this process is elevated; the availability check of the rows that need it.
fn elevated() -> bool {
    current_privilege() == Privilege::Privileged
}

/// The Windows platform rows, in bundle order, before profile filtering. Time-windowed event
/// queries use `options.since` (72 hours by default).
pub fn table(options: &SourceOptions) -> Vec<Source> {
    let windows_dir = host::windows_dir();
    let program_data = host::program_data_dir(&windows_dir);
    let local_app_data = host::local_app_data_dir();
    table_for(options, &windows_dir, &program_data, local_app_data.as_deref(), UserModeTools::detect())
}

/// [`table`] with the Windows, ProgramData and local application data directories and the
/// installed user-mode tools given.
// One push per row keeps the table readable and in bundle order.
#[allow(clippy::vec_init_then_push)]
fn table_for(
    options: &SourceOptions,
    windows_dir: &Path,
    program_data: &Path,
    local_app_data: Option<&Path>,
    tools: UserModeTools,
) -> Vec<Source> {
    let window_ms = events::window_ms(options.since);
    let mut sources = Vec::new();

    // system/
    sources.push(powershell(
        "system/os.txt",
        "Get-CimInstance Win32_OperatingSystem | Format-List Caption,Version,BuildNumber,OSArchitecture,LastBootUpTime",
        Profile::Minimal,
        TIMEOUT_30S,
        "operating system name, version, build and boot time",
    ));
    sources.push(command(
        "system/systeminfo.txt",
        &["systeminfo"],
        Profile::Default,
        TIMEOUT_60S,
        "systeminfo: hardware, firmware and hotfix summary",
    ));
    sources.push(powershell(
        "system/clocks.txt",
        scripts::CLOCKS,
        Profile::Minimal,
        TIMEOUT_30S,
        "UTC time, the local offset from UTC and the last boot time",
    ));
    sources.push(Source::builtin(
        "system/env.txt",
        Box::new(|_reader| host::produce_environment()),
        Profile::Minimal,
        "environment variables that change GPU runtime behaviour",
    ));
    sources.push(command(
        "system/id.txt",
        &["whoami", "/user", "/groups", "/priv", "/fo", "list"],
        Profile::Minimal,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "invoking user, groups and privileges",
    ));
    sources.push(powershell(
        "system/wmi-video.txt",
        "Get-CimInstance Win32_VideoController | Format-List *",
        Profile::Minimal,
        TIMEOUT_30S,
        "display adapters as the WMI video controller class",
    ));
    sources.push(powershell(
        "system/wmi-display-drivers.txt",
        "Get-CimInstance Win32_PnPSignedDriver | Where-Object { $_.DeviceClass -eq 'DISPLAY' } | Format-List \
DeviceName,DriverVersion,DriverDate,InfName,DeviceID,Manufacturer,IsSigned,Signer",
        Profile::Minimal,
        TIMEOUT_60S,
        "installed display driver packages and their signatures",
    ));
    sources.push(powershell(
        "system/monitors.txt",
        scripts::MONITORS,
        Profile::Default,
        TIMEOUT_30S,
        "connected monitors: make, model, year and connector type, without serial numbers",
    ));
    sources.push(command(
        "system/power-sleep-states.txt",
        &["powercfg", "/a"],
        Profile::Default,
        TIMEOUT_30S,
        "available sleep states and why others are unavailable",
    ));
    sources.push(command(
        "system/power-scheme.txt",
        &["powercfg", "/getactivescheme"],
        Profile::Default,
        TIMEOUT_30S,
        "the active power scheme",
    ));
    sources.push(command(
        "system/power-pcie.txt",
        &["powercfg", "/query", "SCHEME_CURRENT", "SUB_PCIEXPRESS"],
        Profile::Default,
        TIMEOUT_30S,
        "PCI Express link state power management settings",
    ));
    sources.push(
        command(
            "system/power-requests.txt",
            &["powercfg", "/requests"],
            Profile::Default,
            TIMEOUT_30S,
            "what is keeping the display or system awake",
        )
        .gate(Gate::Elevated)
        .available(elevated),
    );
    sources.push(powershell(
        "system/gpu-counters.txt",
        scripts::GPU_COUNTERS,
        Profile::Default,
        TIMEOUT_60S,
        "one sample of GPU engine utilisation and memory use per process",
    ));
    sources.push(powershell(
        "system/isolation.txt",
        scripts::ISOLATION,
        Profile::Default,
        TIMEOUT_30S,
        "virtualization-based security, code integrity and hypervisor state",
    ));
    sources.push(
        Source::builtin(
            "system/wsl.txt",
            Box::new(|_reader| wsl::wsl_report("system/wsl.txt")),
            Profile::Default,
            "WSL version, the Direct3D and DXCore libraries it maps into guests, and each distribution's state",
        )
        .timeout(wsl::SOURCE_TIMEOUT),
    );
    sources.push(
        command(
            "system/bcdedit.txt",
            &["bcdedit", "/enum", "{current}"],
            Profile::Default,
            TIMEOUT_30S,
            "boot settings such as test signing and debug mode",
        )
        .gate(Gate::Elevated)
        .available(elevated),
    );

    // devices/
    sources.push(command(
        "devices/pnputil-devices.txt",
        &["pnputil", "/enum-devices", "/class", "Display", "/drivers"],
        Profile::Minimal,
        TIMEOUT_30S,
        "display devices, their problem status and driver candidates",
    ));
    sources.push(command(
        "devices/pnputil-drivers.txt",
        &["pnputil", "/enum-drivers", "/class", "Display"],
        Profile::Default,
        TIMEOUT_30S,
        "display drivers in the driver store",
    ));
    sources.push(
        command(
            "devices/display-class-registry.txt",
            &[
                "reg",
                "query",
                "HKLM\\SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}",
                "/s",
            ],
            Profile::Full,
            TIMEOUT_30S,
            "display device class registry key",
        )
        .cap(Bytes::mib(8)),
    );
    sources.push(
        command(
            "devices/directx-registry.txt",
            &["reg", "query", "HKLM\\SOFTWARE\\Microsoft\\DirectX", "/s"],
            Profile::Default,
            TIMEOUT_30S,
            "DirectX adapters as DXGI sees them: driver version, memory, ids",
        )
        .cap(Bytes::mib(1)),
    );
    sources.push(command(
        "devices/gpu-preference-registry.txt",
        &["reg", "query", "HKCU\\Software\\Microsoft\\DirectX\\UserGpuPreferences"],
        Profile::Default,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "per-application GPU choice on systems with more than one GPU",
    ));
    sources.push(
        command(
            "devices/intel-igfx-registry-machine.txt",
            &["reg", "query", "HKLM\\SOFTWARE\\Intel\\IGFX", "/s"],
            Profile::Default,
            crate::bundle::source::DEFAULT_TIMEOUT,
            "compute-runtime debug keys set in the registry (read before the environment)",
        )
        .cap(Bytes::mib(1)),
    );
    sources.push(
        command(
            "devices/intel-igfx-registry-user.txt",
            &["reg", "query", "HKCU\\Software\\Intel\\IGFX", "/s"],
            Profile::Default,
            crate::bundle::source::DEFAULT_TIMEOUT,
            "compute-runtime debug keys set in the registry (read before the environment)",
        )
        .cap(Bytes::mib(1)),
    );
    sources.push(powershell(
        "devices/khronos-icd.txt",
        scripts::KHRONOS_ICDS,
        Profile::Default,
        TIMEOUT_30S,
        "OpenCL and Vulkan drivers and layers the loaders find, with library versions",
    ));
    sources.push(powershell(
        "devices/pcie-link.txt",
        scripts::PCIE_LINK,
        Profile::Default,
        TIMEOUT_60S,
        "PCIe link speed and width, dedicated memory and BAR ranges: whether Resizable BAR is active",
    ));

    // kernel/
    sources.push(command(
        "kernel/graphicsdrivers-registry.txt",
        &["reg", "query", "HKLM\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers", "/s"],
        Profile::Minimal,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "graphics kernel settings (TDR, scheduler)",
    ));
    sources.push(command(
        "kernel/crashcontrol-registry.txt",
        &["reg", "query", "HKLM\\SYSTEM\\CurrentControlSet\\Control\\CrashControl", "/s"],
        Profile::Minimal,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "whether a crash or watchdog dump can be written at all",
    ));
    sources.push(command(
        "kernel/localdumps-registry.txt",
        &["reg", "query", "HKLM\\SOFTWARE\\Microsoft\\Windows\\Windows Error Reporting\\LocalDumps", "/s"],
        Profile::Default,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "where and how user-mode crash dumps are written",
    ));
    sources.push(command(
        "kernel/dwm-registry.txt",
        &["reg", "query", "HKLM\\SOFTWARE\\Microsoft\\Windows\\Dwm"],
        Profile::Default,
        crate::bundle::source::DEFAULT_TIMEOUT,
        "window manager settings such as the multiplane overlay override (OverlayTestMode)",
    ));
    sources.push(command(
        "kernel/system-events.txt",
        &[
            "wevtutil",
            "qe",
            "System",
            &events::system_events_query(window_ms),
            "/f:text",
            "/rd:true",
            "/c:5000",
        ],
        Profile::Minimal,
        TIMEOUT_60S,
        "display, power and hardware-error events from the System log",
    ));
    sources.push(command(
        "kernel/application-events.txt",
        &[
            "wevtutil",
            "qe",
            "Application",
            &events::application_events_query(window_ms),
            "/f:text",
            "/rd:true",
            "/c:2000",
        ],
        Profile::Default,
        TIMEOUT_60S,
        "application crash and error-reporting events",
    ));
    sources.push(powershell(
        "kernel/graphics-channel-events.txt",
        &events::graphics_channels_script(window_ms),
        Profile::Default,
        TIMEOUT_60S,
        "events of the DxgKrnl, window manager, live dump and Intel graphics channels found on this machine",
    ));
    sources.push(
        command(
            "kernel/etw-providers.txt",
            &["logman", "query", "providers"],
            Profile::Default,
            TIMEOUT_30S,
            "registered tracing providers of Intel graphics, DxgKrnl and display components",
        )
        .keep_lines(&["intel-", "igfx", "dxgkrnl", "display"]),
    );
    sources.push(
        command(
            "kernel/",
            &["wevtutil", "epl", "System", "{outdir}\\System.evtx", &events::time_window_query(window_ms)],
            Profile::Full,
            TIMEOUT_120S,
            "the System event log as a binary .evtx export",
        )
        .binary()
        .identifying()
        .cap(Bytes::mib(64)),
    );
    sources.push(
        Source::file(
            "kernel/setupapi.dev.log",
            windows_dir.join("INF").join("setupapi.dev.log"),
            Profile::Default,
            "device and driver installation log",
        )
        .cap(Bytes::mib(1))
        .tail(),
    );

    // dumps/
    let roots = listings::roots(windows_dir, program_data);
    sources.push(
        Source::builtin(
            listings::REL_PATH,
            Box::new(move |_reader| vec![listings::list_roots(&roots)]),
            Profile::Default,
            "crash dump and GPU hang report files, listed but not copied",
        )
        .gate(Gate::Elevated),
    );
    let wer_dir = program_data.join("Microsoft").join("Windows").join("WER");
    sources.push(
        Source::builtin(
            wer::REL_PATH,
            Box::new(move |reader| vec![wer::produce(&wer_dir, reader)]),
            Profile::Default,
            "GPU hang and live kernel event report parameters (code, module, driver), without dumps",
        )
        .timeout(TIMEOUT_30S)
        .gate(Gate::Elevated),
    );
    let local_app_data = local_app_data.map(Path::to_path_buf);
    sources.push(Source::builtin(
        listings::USER_DUMPS_REL_PATH,
        Box::new(move |_reader| vec![listings::produce_user_dumps(local_app_data.as_deref())]),
        Profile::Default,
        "the invoking user's crash dump files, listed but not copied",
    ));

    // packages/ and tools/
    sources.push(command(
        "packages/driverquery.csv",
        &["driverquery", "/v", "/fo", "csv"],
        Profile::Default,
        TIMEOUT_30S,
        "all loaded drivers with versions and dates",
    ));
    sources.push(powershell(
        "packages/umd-versions.txt",
        scripts::UMD_VERSIONS,
        Profile::Default,
        TIMEOUT_30S,
        "versions of the user-mode graphics, compute and media driver libraries",
    ));
    sources.push(powershell(
        "packages/intel-software.txt",
        scripts::INTEL_SOFTWARE,
        Profile::Default,
        TIMEOUT_60S,
        "installed Intel graphics software and its version",
    ));
    let intel_logs_root = program_data.to_path_buf();
    sources.push(Source::builtin(
        listings::INTEL_LOGS_REL_PATH,
        Box::new(move |_reader| vec![listings::list_intel_logs(&intel_logs_root)]),
        Profile::Default,
        "Intel driver and software installer logs, listed but not copied",
    ));
    sources.extend(level_zero_rows());
    sources.push(
        Source::builtin(
            "tools/opencl.txt",
            Box::new(|_reader| crate::sources::opencl::opencl_list("tools/opencl.txt")),
            Profile::Default,
            "OpenCL platforms and devices as the ICD loader reports them, where clinfo does not exist",
        )
        .timeout(crate::sources::opencl::SOURCE_TIMEOUT)
        .group(TOOL_GROUP),
    );
    sources.push(
        Source::builtin(
            "tools/opencl-build.txt",
            Box::new(|_reader| crate::sources::opencl_build::opencl_build("tools/opencl-build.txt")),
            Profile::Default,
            "Whether each GPU's OpenCL driver builds a small kernel from source: build log, time and binary size",
        )
        .timeout(crate::sources::opencl_build::SOURCE_TIMEOUT)
        .group(crate::sources::level_zero::GROUP),
    );
    if tools.vulkaninfo {
        sources.push(tool(
            "tools/vulkaninfo.txt",
            &["vulkaninfo", "--summary"],
            "Vulkan loader, drivers and devices",
        ));
    }
    if tools.sycl_ls {
        sources.push(tool("tools/sycl-ls.txt", &["sycl-ls"], "SYCL platforms and devices"));
        sources.push(
            Source::builtin(
                "tools/sycl-ls-trace.txt",
                Box::new(|_reader| crate::sources::sycl::sycl_ls_trace("tools/sycl-ls-trace.txt")),
                Profile::Default,
                "sycl-ls with SYCL_UR_TRACE=1: how Unified Runtime discovered its adapters and devices, and why one is missing",
            )
            .timeout(crate::sources::sycl::TIMEOUT)
            .group(TOOL_GROUP),
        );
    }
    if tools.ocloc {
        sources.push(ocloc_row());
    }
    if tools.unitrace {
        sources.push(tool(
            "tools/unitrace-version.txt",
            &["unitrace", "--version"],
            "version of the Level Zero, OpenCL and SYCL application tracer",
        ));
    }
    if tools.vpl_inspect {
        sources.push(tool(
            "tools/vpl-inspect.txt",
            &["vpl-inspect", "-b"],
            "VPL implementations the dispatcher finds: library, acceleration mode, API version, device",
        ));
        sources.push(
            command(
                "tools/vpl-inspect-caps.txt",
                &["vpl-inspect"],
                Profile::Full,
                TOOL_TIMEOUT,
                "decoder, encoder and VPP capabilities of each VPL implementation",
            )
            .group(TOOL_GROUP),
        );
    }
    if let Some(recording) = &options.trace {
        sources.extend(trace::sources(recording, elevated));
    }
    sources.push(command(
        "tools/dxdiag/",
        &["dxdiag", "/whql:off", "/t", "{outdir}\\dxdiag.txt"],
        Profile::Full,
        TIMEOUT_120S,
        "DirectX diagnostic report",
    ));
    sources
}

/// The Intel GPUs the OS sees, without any driver call, in BDF order.
pub fn gpus_from_os() -> Vec<GpuDevice> {
    gpus::gpus_from_os()
}

/// This machine's names and user, including the registry host name and domain; no DNS query.
pub fn local_identity() -> Context {
    host::local_identity()
}

/// This machine's names without any lookup; never blocks.
pub fn local_identity_without_lookups() -> Context {
    host::local_identity_without_lookups()
}

/// One line naming the OS, e.g. "Windows 11 Pro 24H2, build 26100.2314, x64".
pub fn os_description() -> String {
    host::os_description()
}

/// The privilege of this process: Privileged when the token is elevated.
pub fn current_privilege() -> Privilege {
    #[cfg(windows)]
    {
        if crate::sys::windows::is_elevated() {
            return Privilege::Privileged;
        }
    }
    Privilege::Unprivileged
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
