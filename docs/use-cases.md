# Use cases

What an Intel GPU is used for, the layers of the software and firmware stack each use needs, who
owns each layer and where to report a problem with it, and how to check each layer: by hand with
the commands below, or from the bundle files `xe-bug-report` writes.

Every use case also needs the layers of the first one, "Device and kernel driver". A `-` means the
layer is not part of the stack on that platform or ships inside another layer there (on Windows the
GPU firmware comes with the driver package). In the commands, `<bdf>` is the GPU's PCI address
(`0000:03:00.0`), `<device id>` its PCI device id (`0xa721`), `<n>` its DRM card number and `<pid>`
a process id; `kernel.cl` is any OpenCL C kernel, such as the one the compile checks build
(`src/sources/probe_kernel.cl`). In the bundle file names,
`<dev>` is the PCI address with `-` for `:`, and of `packages/dpkg.txt`, `packages/rpm.txt` and
`packages/pacman.txt` a bundle has the one of the host's package manager.

A problem usually belongs to the lowest layer whose check fails. When every layer checks out, it
belongs to the layer the failing call enters first: Level Zero or OpenCL calls to the compute
runtime, VA-API or VPL calls to the media driver, Vulkan or OpenGL calls to Mesa. In a bundle,
`results.txt` gathers the result lines of the check files, so it is the place to start looking for
that layer, and `timeline.txt` puts the errors, resets, dumps and crashes in time order.

<!-- use-cases:begin (generated from tests/use_cases/map.rs) -->
## Device and kernel driver

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| PCIe link, BARs and platform firmware | the board or system vendor's firmware: the vendor's support | `sudo lspci -vvv -s <bdf>`<br>`sudo dmidecode -t bios -t system`<br>bundle: `system/dmi.txt`, `pci/lspci-tree.txt`, `pci/<dev>/link-chain.txt`, `pci/<dev>/lspci-vvv-*`, `devices/<dev>/bars.txt`, `devices/<dev>/iommu.txt`, `devices/<dev>/power.txt` | `Get-PnpDevice -Class Display -PresentOnly \| Get-PnpDeviceProperty -KeyName DEVPKEY_PciDevice_CurrentLinkSpeed, DEVPKEY_PciDevice_CurrentLinkWidth`<br>`powercfg /query SCHEME_CURRENT SUB_PCIEXPRESS`<br>bundle: `system/systeminfo.txt`, `devices/pcie-link.txt`, `system/power-pcie.txt` |
| GPU firmware (GuC, HuC, GSC, DMC) | [linux-firmware](https://gitlab.com/kernel-firmware/linux-firmware): [linux-firmware@kernel.org](mailto:linux-firmware@kernel.org)<br>[igsc](https://github.com/intel/igsc): [issues](https://github.com/intel/igsc/issues) | `modinfo -F firmware xe`<br>`sudo dmesg \| grep -iE 'guc\|huc\|gsc\|dmc'`<br>`sudo cat /sys/kernel/debug/dri/<n>/gt0/uc/guc_info`<br>`sudo igsc fw version`<br>bundle: `kernel/firmware.txt`, `kernel/kmsg.txt`, `system/igsc.txt`, `devices/<dev>/debugfs/` | - |
| Kernel driver (xe or i915) | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues) | `modinfo xe`<br>`sudo dmesg --level=err,warn`<br>`cat /proc/sys/kernel/tainted`<br>bundle: `kernel/modinfo-xe.txt`, `kernel/modinfo-i915.txt`, `kernel/modprobe-config.txt`, `kernel/config.txt`, `kernel/xe-parameters/`, `kernel/kmsg.txt`, `kernel/kmsg-prev-boot.txt`, `system/state.txt`, `devices/<dev>/links.txt`, `devices/<dev>/sysfs/` | - |
| Driver package (kernel and user mode) | Intel graphics driver for Windows: [forum](https://community.intel.com/t5/Graphics/bd-p/graphics) | - | `pnputil /enum-devices /class Display /drivers`<br>`pnputil /enum-drivers /class Display`<br>bundle: `devices/pnputil-devices.txt`, `devices/pnputil-drivers.txt`, `system/wmi-display-drivers.txt`, `packages/driverquery.csv`, `packages/umd-versions.txt`, `packages/intel-software.txt`, `kernel/system-events.txt`, `kernel/setupapi.dev.log` |
| Device nodes and access rights | the distribution (udev rules, groups, LSM policy): the distribution's bug tracker | `ls -l /dev/dri /dev/dri/by-path`<br>`id`<br>bundle: `system/dev-dri.txt`, `system/id.txt`, `system/security.txt`, `system/selinux-denials.txt` | `whoami /groups /priv`<br>bundle: `system/id.txt` |

## Level Zero compute

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Compute runtime (NEO), Level Zero driver | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues) | `ocloc --version`<br>`ONEAPI_DEVICE_SELECTOR=level_zero:gpu sycl-ls`<br>bundle: `tools/level-zero.txt`, `system/gpu-runtime.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt`, `system/env.txt`, `system/umd-config.txt`, `devices/probe.txt` | `ocloc --version`<br>`$env:ONEAPI_DEVICE_SELECTOR = 'level_zero:gpu'; sycl-ls`<br>bundle: `tools/level-zero.txt`, `packages/umd-versions.txt`, `tools/ocloc-version.txt`, `devices/intel-igfx-registry-machine.txt`, `devices/intel-igfx-registry-user.txt`, `system/env.txt` |
| Graphics compiler (IGC) | [intel-graphics-compiler](https://github.com/intel/intel-graphics-compiler): [issues](https://github.com/intel/intel-graphics-compiler/issues) | `ocloc compile -file kernel.cl -device <device id> -out_dir out`<br>`ldconfig -N -v 2>/dev/null \| grep -E 'libigc\|libigdfcl'`<br>bundle: `tools/level-zero-build.txt`, `tools/opencl-build.txt`, `system/gpu-runtime.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | `ocloc compile -file kernel.cl -device <device id> -out_dir out`<br>`Get-ChildItem $env:SystemRoot\System32\DriverStore\FileRepository\iigd*\igc64.dll \| ForEach-Object VersionInfo`<br>bundle: `tools/level-zero-build.txt`, `tools/opencl-build.txt`, `packages/umd-versions.txt`, `tools/ocloc-version.txt` |
| Level Zero loader | [level-zero](https://github.com/oneapi-src/level-zero): [issues](https://github.com/oneapi-src/level-zero/issues) | `ldconfig -N -v 2>/dev/null \| grep -E 'libze_(loader\|intel_gpu)'`<br>`xpu-smi --version`<br>bundle: `tools/level-zero.txt`, `system/ldconfig.txt`, `xpu-smi/version.txt` | `(Get-Item $env:SystemRoot\System32\ze_loader.dll).VersionInfo`<br>`xpu-smi --version`<br>bundle: `tools/level-zero.txt`, `devices/khronos-icd.txt`, `packages/umd-versions.txt`, `xpu-smi/version.txt` |

## OpenCL

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Compute runtime (NEO), OpenCL driver | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues) | `clinfo -l`<br>`clinfo`<br>bundle: `tools/clinfo-list.txt`, `tools/clinfo.txt`, `tools/clinfo-limits.txt`, `tools/opencl-build.txt`, `system/gpu-runtime.txt` | `ocloc --version`<br>`Get-ItemProperty HKLM:\SOFTWARE\Khronos\OpenCL\Vendors`<br>bundle: `tools/opencl.txt`, `tools/opencl-build.txt`, `devices/khronos-icd.txt`, `packages/umd-versions.txt` |
| Graphics compiler (IGC) | [intel-graphics-compiler](https://github.com/intel/intel-graphics-compiler): [issues](https://github.com/intel/intel-graphics-compiler/issues) | `ocloc compile -file kernel.cl -device <device id> -out_dir out`<br>`ldconfig -N -v 2>/dev/null \| grep -E 'libigc\|libigdfcl'`<br>bundle: `tools/level-zero-build.txt`, `tools/opencl-build.txt`, `system/gpu-runtime.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | `ocloc compile -file kernel.cl -device <device id> -out_dir out`<br>`Get-ChildItem $env:SystemRoot\System32\DriverStore\FileRepository\iigd*\igc64.dll \| ForEach-Object VersionInfo`<br>bundle: `tools/level-zero-build.txt`, `tools/opencl-build.txt`, `packages/umd-versions.txt`, `tools/ocloc-version.txt` |
| OpenCL ICD loader | [ocl-icd](https://github.com/OCL-dev/ocl-icd): [issues](https://github.com/OCL-dev/ocl-icd/issues)<br>[OpenCL-ICD-Loader](https://github.com/KhronosGroup/OpenCL-ICD-Loader): [issues](https://github.com/KhronosGroup/OpenCL-ICD-Loader/issues) | `ls -l /etc/OpenCL/vendors`<br>`ldconfig -N -v 2>/dev/null \| grep libOpenCL`<br>bundle: `system/icd.txt`, `system/ldconfig.txt` | `Get-ItemProperty HKLM:\SOFTWARE\Khronos\OpenCL\Vendors`<br>`(Get-Item $env:SystemRoot\System32\OpenCL.dll).VersionInfo`<br>bundle: `tools/opencl.txt`, `devices/khronos-icd.txt`, `packages/umd-versions.txt` |

## SYCL and oneAPI

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| SYCL runtime and Unified Runtime | [intel/llvm (DPC++)](https://github.com/intel/llvm): [issues](https://github.com/intel/llvm/issues) | `sycl-ls --verbose`<br>`SYCL_UR_TRACE=1 sycl-ls`<br>`icpx --version`<br>bundle: `tools/sycl-ls.txt`, `tools/sycl-ls-trace.txt`, `tools/icpx-version.txt`, `system/ldconfig.txt`, `system/gpu-runtime.txt` | `sycl-ls --verbose`<br>`$env:SYCL_UR_TRACE = 1; sycl-ls`<br>bundle: `tools/sycl-ls.txt`, `tools/sycl-ls-trace.txt` |
| Compute runtime (NEO), Level Zero driver | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues) | `ocloc --version`<br>`ONEAPI_DEVICE_SELECTOR=level_zero:gpu sycl-ls`<br>bundle: `tools/level-zero.txt`, `system/gpu-runtime.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt`, `system/env.txt`, `system/umd-config.txt`, `devices/probe.txt` | `ocloc --version`<br>`$env:ONEAPI_DEVICE_SELECTOR = 'level_zero:gpu'; sycl-ls`<br>bundle: `tools/level-zero.txt`, `packages/umd-versions.txt`, `tools/ocloc-version.txt`, `devices/intel-igfx-registry-machine.txt`, `devices/intel-igfx-registry-user.txt`, `system/env.txt` |
| Level Zero loader | [level-zero](https://github.com/oneapi-src/level-zero): [issues](https://github.com/oneapi-src/level-zero/issues) | `ldconfig -N -v 2>/dev/null \| grep -E 'libze_(loader\|intel_gpu)'`<br>`xpu-smi --version`<br>bundle: `tools/level-zero.txt`, `system/ldconfig.txt`, `xpu-smi/version.txt` | `(Get-Item $env:SystemRoot\System32\ze_loader.dll).VersionInfo`<br>`xpu-smi --version`<br>bundle: `tools/level-zero.txt`, `devices/khronos-icd.txt`, `packages/umd-versions.txt`, `xpu-smi/version.txt` |

## GPU metrics

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Access to the observation interface (observation_paranoid, perf_stream_paranoid) | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues)<br>the distribution (udev rules, groups, LSM policy): the distribution's bug tracker | `sysctl dev.xe.observation_paranoid dev.i915.perf_stream_paranoid`<br>`id`<br>bundle: `tools/level-zero-metrics.txt`, `system/security.txt`, `system/id.txt`, `system/dev-dri.txt` | - |
| Metrics Discovery (MDAPI) | [metrics-discovery](https://github.com/intel/metrics-discovery): [issues](https://github.com/intel/metrics-discovery/issues) | `ldconfig -N -v 2>/dev/null \| grep libigdmd`<br>bundle: `tools/level-zero-metrics.txt`, `system/gpu-runtime.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | `Get-ChildItem $env:SystemRoot\System32\DriverStore\FileRepository\iigd*\igdmd64.dll \| ForEach-Object VersionInfo`<br>bundle: `tools/level-zero-metrics.txt`, `packages/umd-versions.txt` |
| Metrics Library | [metrics-library](https://github.com/intel/metrics-library): [issues](https://github.com/intel/metrics-library/issues) | `ldconfig -N -v 2>/dev/null \| grep libigdml`<br>bundle: `system/gpu-runtime.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | `Get-ChildItem $env:SystemRoot\System32\DriverStore\FileRepository\iigd*\igdml64.dll \| ForEach-Object VersionInfo`<br>bundle: `packages/umd-versions.txt` |
| Level Zero metrics (zet) in the compute runtime | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues) | `unitrace --metric-list`<br>bundle: `tools/level-zero-metrics.txt`, `system/env.txt` | `unitrace --metric-list`<br>bundle: `tools/level-zero-metrics.txt`, `system/env.txt` |

## Media

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| VA-API (libva) | [libva](https://github.com/intel/libva): [issues](https://github.com/intel/libva/issues) | `vainfo --display drm`<br>`ldconfig -N -v 2>/dev/null \| grep libva`<br>bundle: `tools/vainfo.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | - |
| Media driver (iHD) | [media-driver](https://github.com/intel/media-driver): [issues](https://github.com/intel/media-driver/issues) | `LIBVA_DRIVER_NAME=iHD vainfo --display drm`<br>bundle: `tools/vainfo.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | - |
| Graphics memory manager (gmmlib) | [gmmlib](https://github.com/intel/gmmlib): [issues](https://github.com/intel/gmmlib/issues) | `ldconfig -N -v 2>/dev/null \| grep libigdgmm`<br>bundle: `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | - |
| VPL dispatcher and GPU runtime | [libvpl](https://github.com/intel/libvpl): [issues](https://github.com/intel/libvpl/issues)<br>[vpl-gpu-rt](https://github.com/intel/vpl-gpu-rt): [issues](https://github.com/intel/vpl-gpu-rt/issues) | `vpl-inspect -b`<br>`ldconfig -N -v 2>/dev/null \| grep -E 'libvpl\|libmfx-gen'`<br>bundle: `tools/vpl-inspect.txt`, `tools/vpl-inspect-caps.txt`, `system/ldconfig.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | `vpl-inspect -b`<br>`Get-ChildItem $env:SystemRoot\System32\DriverStore\FileRepository\iigd*\libmfx*.dll \| ForEach-Object VersionInfo`<br>bundle: `tools/vpl-inspect.txt`, `tools/vpl-inspect-caps.txt`, `packages/umd-versions.txt` |

## 3D graphics

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Mesa drivers (iris, ANV) | [Mesa](https://gitlab.freedesktop.org/mesa/mesa): [issues](https://gitlab.freedesktop.org/mesa/mesa/-/issues) | `vulkaninfo --summary`<br>`eglinfo -B`<br>bundle: `tools/vulkaninfo.txt`, `tools/eglinfo.txt`, `system/icd.txt`, `system/umd-config.txt`, `packages/dpkg.txt` or `packages/rpm.txt` or `packages/pacman.txt` | - |
| Vulkan loader | [Vulkan-Loader](https://github.com/KhronosGroup/Vulkan-Loader): [issues](https://github.com/KhronosGroup/Vulkan-Loader/issues) | `vulkaninfo --summary`<br>`ls -l /usr/share/vulkan/icd.d /etc/vulkan/icd.d`<br>bundle: `tools/vulkaninfo.txt`, `system/icd.txt` | `vulkaninfo --summary`<br>bundle: `tools/vulkaninfo.txt`, `devices/khronos-icd.txt` |
| DirectX and GPU selection | Windows: Microsoft, through the Feedback Hub | - | `dxdiag /t dxdiag.txt`<br>`reg query HKLM\SOFTWARE\Microsoft\DirectX /s`<br>bundle: `devices/directx-registry.txt`, `devices/gpu-preference-registry.txt`, `tools/dxdiag/` |

## Display

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Display in the kernel driver (KMS) | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues) | `grep . /sys/class/drm/card<n>-*/status`<br>`sudo cat /sys/kernel/debug/dri/<n>/i915_display_info`<br>bundle: `devices/<dev>/display.txt`, `devices/<dev>/debugfs/` | - |
| Monitors and the window manager | the compositor or X server: the compositor's or desktop's bug tracker<br>Windows: Microsoft, through the Feedback Hub | `loginctl show-session <id> -p Type -p Desktop -p State`<br>`sudo cat /sys/kernel/debug/dri/<n>/clients`<br>bundle: `system/display-session.txt`, `devices/<dev>/display.txt` | `Get-CimInstance -Namespace root\wmi -ClassName WmiMonitorConnectionParams`<br>`reg query HKLM\SOFTWARE\Microsoft\Windows\Dwm`<br>bundle: `system/monitors.txt`, `kernel/dwm-registry.txt`, `kernel/graphics-channel-events.txt` |

## Telemetry and management

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| xpu-smi | [xpumanager (xpu-smi)](https://github.com/intel/xpumanager): [issues](https://github.com/intel/xpumanager/issues) | `xpu-smi discovery`<br>`xpu-smi stats -d <bdf>`<br>`xpu-smi health -d <bdf>`<br>bundle: `xpu-smi/discovery.json`, `xpu-smi/<dev>/stats.json`, `xpu-smi/<dev>/health.json`, `xpu-smi/<dev>/config.txt`, `xpu-smi/<dev>/samples.csv` | `xpu-smi discovery`<br>`xpu-smi stats -d <bdf>`<br>bundle: `xpu-smi/discovery.json`, `xpu-smi/<dev>/stats.json`, `xpu-smi/<dev>/config.txt`, `xpu-smi/<dev>/samples.csv` |
| Level Zero Sysman in the compute runtime | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues) | `xpu-smi discovery -d <bdf>`<br>bundle: `tools/level-zero.txt` | `xpu-smi discovery -d <bdf>`<br>bundle: `tools/level-zero.txt` |
| hwmon and platform telemetry | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>the kernel's platform drivers (intel_vsec, intel_pmt): [platform-driver-x86@vger.kernel.org](mailto:platform-driver-x86@vger.kernel.org) | `sensors`<br>`ls /sys/class/intel_pmt`<br>bundle: `devices/<dev>/sysfs/`, `system/power.txt`, `system/platform-devices.txt` | - |
| intel_gpu_top | [igt-gpu-tools](https://gitlab.freedesktop.org/drm/igt-gpu-tools): [issues](https://gitlab.freedesktop.org/drm/igt-gpu-tools/-/issues) | `intel_gpu_top -L`<br>`sudo gputop`<br>bundle: `tools/intel_gpu_top.txt` | - |
| GPU performance counters | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues)<br>Windows: Microsoft, through the Feedback Hub | `grep . /sys/class/drm/card<n>/gt/gt0/{rps_act_freq_mhz,rc6_residency_ms,throttle_reason_*}`<br>`sudo grep drm- /proc/<pid>/fdinfo/<fd>`<br>bundle: `system/gpu-activity.txt`, `system/drm-clients.txt` | `Get-Counter '\GPU Engine(*)\Utilization Percentage'`<br>bundle: `system/gpu-counters.txt` |

## Errors and crashes

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Error capture in the kernel driver (devcoredump, drm-ras) | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues) | `ls /sys/class/devcoredump`<br>`sudo cat /sys/class/drm/card<n>/device/devcoredump/data`<br>bundle: `dumps/<dev>/`, `devices/<dev>/ras-counters.json`, `kernel/kmsg.txt`, `kernel/kmsg-prev-boot.txt`, `kernel/gpu-history.txt`, `timeline.txt` | - |
| Live kernel reports, bugchecks and TDRs | Windows: Microsoft, through the Feedback Hub<br>Intel graphics driver for Windows: [forum](https://community.intel.com/t5/Graphics/bd-p/graphics) | - | `Get-ChildItem $env:SystemRoot\LiveKernelReports -Recurse`<br>`Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Display'} -MaxEvents 50`<br>bundle: `dumps/wer-kernel-reports.txt`, `dumps/listings.txt`, `kernel/system-events.txt`, `kernel/crashcontrol-registry.txt`, `timeline.txt` |
| Firmware crash logs | the kernel's platform drivers (intel_vsec, intel_pmt): [platform-driver-x86@vger.kernel.org](mailto:platform-driver-x86@vger.kernel.org)<br>[xpumanager (xpu-smi)](https://github.com/intel/xpumanager): [issues](https://github.com/intel/xpumanager/issues) | `ls /sys/class/intel_pmt`<br>`sudo xpu-smi crashlog --extract -d <bdf> --output . --decode`<br>bundle: `dumps/<dev>/pmt-crashlog*.txt`, `dumps/<dev>/pmt-crashlog*.bin`, `xpu-smi/<dev>/crashlog/` | - |
| RAS error records | [xpumanager (xpu-smi)](https://github.com/intel/xpumanager): [issues](https://github.com/intel/xpumanager/issues) | `sudo xpu-smi raslog -f raslog.cper -j`<br>`xpu-smi --query-gpu=ras.reset,ras.driver.errors --id=<bdf> --format=csv`<br>bundle: `xpu-smi/raslog/`, `xpu-smi/<dev>/ras-counters.csv` | `xpu-smi --query-gpu=ras.reset,ras.driver.errors --id=<bdf> --format=csv`<br>bundle: `xpu-smi/<dev>/ras-counters.csv` |
| PCIe errors (AER) | the board or system vendor's firmware: the vendor's support | `sudo lspci -vvv -s <bdf>`<br>`sudo dmesg \| grep -iE 'aer\|pcieport'`<br>bundle: `pci/<dev>/link-chain.txt`, `pci/<dev>/lspci-vvv-*`, `kernel/kmsg.txt` | `Get-WinEvent -FilterHashtable @{LogName='System'; ProviderName='Microsoft-Windows-WHEA-Logger'} -MaxEvents 50`<br>bundle: `kernel/system-events.txt` |
| Crashes in the user-mode libraries | the library at the top of the backtrace: that library's project, from the rows above | `coredumpctl list`<br>`coredumpctl info <pid>`<br>bundle: `tools/coredumpctl.txt`, `tools/coredump-*.txt` | `Get-WinEvent -FilterHashtable @{LogName='Application'; Id=1000} -MaxEvents 50`<br>`reg query "HKLM\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps"`<br>bundle: `dumps/user-crashdumps.txt`, `kernel/application-events.txt`, `kernel/localdumps-registry.txt` |

## Hangs and performance

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| Driver trace (--trace) | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues)<br>Intel graphics driver for Windows: [forum](https://community.intel.com/t5/Graphics/bd-p/graphics) | `sudo xe-bug-report --trace 30`<br>bundle: `tools/gpu-trace.txt`, `tools/gpu-trace.dat` | `xe-bug-report --trace 30 (elevated)`<br>bundle: `tools/gpu-trace.txt`, `tools/gpu-trace.etl` |
| GuC scheduling and its log | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues) | `sudo cat /sys/kernel/debug/dri/<n>/gt0/uc/guc_log`<br>`sudo cat /sys/module/drm/parameters/debug`<br>bundle: `devices/<dev>/guc-log/`, `devices/<dev>/debugfs/`, `kernel/drm-debug.txt` | - |
| Hang detection and recovery (TDR) | Windows: Microsoft, through the Feedback Hub | - | `reg query HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers`<br>bundle: `kernel/graphicsdrivers-registry.txt`, `dumps/wer-kernel-reports.txt` |
| Work completion and GPU clients | [compute-runtime](https://github.com/intel/compute-runtime): [issues](https://github.com/intel/compute-runtime/issues)<br>[drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues)<br>[drm/i915](https://gitlab.freedesktop.org/drm/i915/kernel): [issues](https://gitlab.freedesktop.org/drm/i915/kernel/-/issues)<br>Windows: Microsoft, through the Feedback Hub | `xe-bug-report --minimal --probe`<br>`sudo grep -s drm-engine /proc/*/fdinfo/*`<br>bundle: `devices/probe.txt`, `system/drm-clients.txt`, `processes/<pid>/` | `Get-Counter '\GPU Engine(*)\Utilization Percentage'`<br>bundle: `system/gpu-counters.txt` |
| Application tracer | [pti-gpu (unitrace)](https://github.com/intel/pti-gpu): [issues](https://github.com/intel/pti-gpu/issues) | `unitrace --version`<br>bundle: `tools/unitrace-version.txt` | `unitrace --version`<br>bundle: `tools/unitrace-version.txt` |

## Virtualisation

| Layer | Owner and where to report | Linux | Windows |
|---|---|---|---|
| SR-IOV in the kernel driver | [drm/xe](https://gitlab.freedesktop.org/drm/xe/kernel): [issues](https://gitlab.freedesktop.org/drm/xe/kernel/-/issues) | `grep -s . /sys/bus/pci/devices/<bdf>/sriov_*`<br>bundle: `devices/<dev>/links.txt`, `devices/<dev>/sysfs/` | - |
| Containers, virtual machines and isolation | the container runtime or hypervisor: its vendor or the distribution<br>Windows: Microsoft, through the Feedback Hub | `systemd-detect-virt`<br>`cat /proc/1/cgroup`<br>bundle: `system/container.txt`, `system/virt.txt`, `system/virt-container.txt` | `Get-CimInstance -Namespace root\Microsoft\Windows\DeviceGuard -ClassName Win32_DeviceGuard`<br>bundle: `system/isolation.txt` |
| The WSL GPU path (/dev/dxg) | [WSL](https://github.com/microsoft/WSL): [issues](https://github.com/microsoft/WSL/issues) | `ls -l /dev/dxg /usr/lib/wsl/lib`<br>bundle: `system/wsl.txt` | `wsl --version`<br>`wsl --list --verbose`<br>bundle: `system/wsl.txt` |

<!-- use-cases:end -->
