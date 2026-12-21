<!-- SPDX-License-Identifier: MIT -->
# xe-bug-report

[![ci](https://github.com/team-blue-savery42/xe-bug-report/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/team-blue-savery42/xe-bug-report/actions/workflows/ci.yml)
[![coverage](https://codecov.io/gh/team-blue-savery42/xe-bug-report/branch/main/graph/badge.svg)](https://codecov.io/gh/team-blue-savery42/xe-bug-report)
[![maintainability](https://sonarcloud.io/api/project_badges/measure?project=team-blue-savery42_xe-bug-report&metric=sqale_rating)](https://sonarcloud.io/summary/overall?id=team-blue-savery42_xe-bug-report)
[![release](https://github.com/team-blue-savery42/xe-bug-report/actions/workflows/release.yml/badge.svg)](https://github.com/team-blue-savery42/xe-bug-report/actions/workflows/release.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/team-blue-savery42/xe-bug-report/blob/main/LICENSE)
[![MSRV: 1.99](https://img.shields.io/badge/MSRV-1.99-orange.svg)](https://github.com/team-blue-savery42/xe-bug-report/blob/main/Cargo.toml)

GPU diagnostic collector for Linux and Windows. Writes one redacted zip of kernel logs, sysfs and
debugfs attributes, PCI state, package lists and `xpu-smi` output, with a `manifest.json` that
records what was collected, what was not, and why.

This tool is created for my own benefit as a user of a B70 Pro card while working on native Intel GPU support for Modular's MAX. Bring-up problems span the firmware, the kernel driver, Level Zero and the compute runtime, and a useful report needs all of them from the same moment, including from machines where the GPU stack does not start. The tool does not use or require MAX, and is in no way related to, endorsed by, or supported by Modular or MAX.

> [!NOTE]
> xe-bug-report is an independent project. It is not affiliated with, endorsed by, sponsored by or supported by Intel Corporation. 

> [!WARNING]
> AI disclaimer. Coding LLMs were used in Windows development, Markdown files, GitHub CI, and some unit testing as well as code review.

## Contents

- [Install](#install)
- [Dependencies](#dependencies)
- [Usage](#usage)
- [Configuration file](#configuration-file)
- [Profiles](#profiles)
- [Exit codes](#exit-codes)
- [Use cases](#use-cases)
- [What is collected](#what-is-collected)
  - [Linux](#linux)
  - [Windows](#windows)
- [Access required](#access-required)
- [Privacy](#privacy)
- [Bundle layout](#bundle-layout)
- [Timeline](#timeline)
- [Manifest](#manifest)
- [Hang safety and signals](#hang-safety-and-signals)
- [Troubleshooting](#troubleshooting)
  - [Application traces (unitrace)](#application-traces-unitrace)
- [Development](#development)

## Install

Each version is published on the
[releases page](https://github.com/team-blue-savery42/xe-bug-report/releases) with `SHA256SUMS`:

| System | File |
|---|---|
| Debian 12 and newer | `xe-bug-report_<version>_deb12_amd64.deb` |
| Ubuntu 24.04 / 26.04 | `xe-bug-report_<version>_ubuntu24.04_amd64.deb` / `..._ubuntu26.04_amd64.deb` |
| RHEL 8 / 9 and rebuilds (Alma, Rocky) | `xe-bug-report-<version>-1.el8.x86_64.rpm` / `...-1.el9.x86_64.rpm` |
| Arch Linux | `xe-bug-report-<version>-1-x86_64.pkg.tar.zst`, or the AUR package `xe-bug-report` |
| any Linux with glibc 2.28 or newer | `xe-bug-report-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Windows (x86-64) | `xe-bug-report-<version>-x86_64-pc-windows-msvc.zip` |

From crates.io or source (Rust 1.99 or newer; `rust-toolchain.toml` pins 1.99.1):

```sh
cargo install --locked xe-bug-report
cargo build --release --locked    # target/release/xe-bug-report
```

The Linux binary needs only glibc (`libc`, `libgcc_s`) at the version it was built against:
`objdump -T xe-bug-report | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -1`. It runs from wherever
it is copied. Packaging is described in [CONTRIBUTING.md](CONTRIBUTING.md#packaging).

## Dependencies

The binary needs only glibc on Linux. On Windows the C runtime is linked in, so it needs nothing
beyond Windows itself. Every tool below is optional: a missing one leaves its sources `skipped` with
`<tool> not installed`, and the rest of the bundle is collected. Tools are found on
PATH or the [configuration file](#configuration-file).

Linux:

| Tool | From | Collects |
|---|---|---|
| `xpu-smi` | [Intel XPU Manager](https://github.com/intel/xpumanager) | `xpu-smi/` |
| `iclg` | [Intel Crash Log](https://github.com/intel/crashlog) | `xpu-smi/<dev>/crashlog/` |
| `ipmitool` | [ipmitool](https://github.com/ipmitool/ipmitool) | `system/bmc-*.txt` |
| `lspci` | pciutils | `pci/` |
| `journalctl` | systemd | the kernel log (`kernel/kmsg*.txt`) |
| `coredumpctl` | systemd | `tools/coredumpctl.txt`, `tools/coredump-*.txt` |
| `systemd-detect-virt` | systemd | `system/virt.txt`, `system/virt-container.txt` |
| `modinfo` | kmod | `kernel/modinfo-*.txt` |
| `dkms` | DKMS | `kernel/dkms.txt` |
| `ldconfig` | glibc | `system/ldconfig.txt`, `system/gpu-runtime.txt` |
| `ocloc` | [Intel Graphics Compute Runtime](https://github.com/intel/compute-runtime) | `system/gpu-runtime.txt` |
| `igsc` | [igsc](https://github.com/intel/igsc) | `system/igsc.txt` |
| `dpkg-query` | dpkg | `packages/dpkg.txt`, `packages/apt-origin.txt` |
| `apt-cache` | apt | `packages/apt-origin.txt` |
| `rpm` | RPM | `packages/rpm*.txt` |
| `dnf` | DNF | `packages/dnf-origin.txt` |
| `pacman` | pacman | `packages/pacman*.txt` |
| `clinfo` | [clinfo](https://github.com/Oblomov/clinfo) | `tools/clinfo*.txt` |
| `vainfo` | [libva-utils](https://github.com/intel/libva-utils) | `tools/vainfo.txt` |
| `vpl-inspect` | [VPL tools](https://github.com/intel/libvpl-tools) | `tools/vpl-inspect*.txt` |
| `vulkaninfo` | Vulkan-Tools | `tools/vulkaninfo.txt` |
| `eglinfo` | Mesa demos | `tools/eglinfo.txt` |
| `sycl-ls` | [Intel oneAPI DPC++](https://github.com/intel/llvm) | `tools/sycl-ls.txt`, `tools/sycl-ls-trace.txt` |
| `icpx` | [Intel oneAPI DPC++](https://github.com/intel/llvm) | `tools/icpx-version.txt` |
| `intel_gpu_top` | [igt-gpu-tools](https://gitlab.freedesktop.org/drm/igt-gpu-tools) | `tools/intel_gpu_top.txt` |
| `trace-cmd` | [trace-cmd](https://git.kernel.org/pub/scm/utils/trace-cmd/trace-cmd.git) | `tools/gpu-trace.*` (`--trace`) |
| `unitrace` | [Intel PTI-GPU](https://github.com/intel/pti-gpu) | `tools/unitrace-version.txt` |

Windows (all but `xpu-smi`, `vulkaninfo`, `sycl-ls`, `ocloc`, `unitrace` and `vpl-inspect` ship
with Windows; those run from the system directory only, `System32`, never from PATH or the
configuration file). In an elevated run, programs get no .NET profiler or start-up hook variables
and PowerShell loads no modules from the user's own folders, since programs that are not elevated
may change the user environment an elevated run inherits:

| Tool | From | Collects |
|---|---|---|
| `xpu-smi` | [Intel XPU Manager](https://github.com/intel/xpumanager) | `xpu-smi/` |
| `powershell.exe` | Windows | GPU enumeration and the WMI, registry and counter queries |
| `reg` | Windows | `devices/*-registry.txt`, `kernel/*-registry.txt` |
| `pnputil` | Windows | `devices/pnputil-*.txt` |
| `wevtutil` | Windows | `kernel/*-events.txt`, `kernel/System.evtx` |
| `systeminfo` | Windows | `system/systeminfo.txt` |
| `driverquery` | Windows | `packages/driverquery.csv` |
| `powercfg` | Windows | `system/power-*.txt` |
| `bcdedit` | Windows | `system/bcdedit.txt` |
| `logman` | Windows | `kernel/etw-providers.txt` |
| `whoami` | Windows | `system/id.txt` |
| `dxdiag` | Windows | `tools/dxdiag/` (`--full`) |
| `wpr` | Windows | `tools/gpu-trace.*` (`--trace`) |
| `vulkaninfo` | Vulkan runtime or [Vulkan-Tools](https://github.com/KhronosGroup/Vulkan-Tools) | `tools/vulkaninfo.txt` |
| `sycl-ls` | [Intel oneAPI DPC++](https://github.com/intel/llvm) | `tools/sycl-ls.txt`, `tools/sycl-ls-trace.txt` |
| `ocloc` | [Intel Graphics Compute Runtime](https://github.com/intel/compute-runtime) or oneAPI | `tools/ocloc-version.txt` |
| `unitrace` | [Intel PTI-GPU](https://github.com/intel/pti-gpu) | `tools/unitrace-version.txt` |
| `vpl-inspect` | [VPL tools](https://github.com/intel/libvpl-tools) | `tools/vpl-inspect*.txt` |

Related Intel projects:

- [Level Zero loader](https://github.com/oneapi-src/level-zero): needed by
  `xpu-smi`, `tools/level-zero.txt`, `tools/level-zero-metrics.txt`, `tools/level-zero-build.txt`
  and `--probe`.
- [Metrics Discovery](https://github.com/intel/metrics-discovery) and
  [Metrics Library](https://github.com/intel/metrics-library): what `tools/level-zero-metrics.txt`
  checks; the compute runtime loads them for GPU metrics.
- [Intel Graphics Compute Runtime](https://github.com/intel/compute-runtime): defines
  the debug keys recorded in `system/env.txt`.
- [igsc](https://github.com/intel/igsc): GPU firmware update tool; only its read-only
  `list-devices` and `version` commands are run, for `system/igsc.txt`.

## Usage

```text
Collect GPU diagnostics into a redacted zip bundle

Usage: xe-bug-report [--output <file>] [--device <bdf,...>] [--minimal | --full] [--samples <n>]
       [--since <duration>] [--no-redact] [--list] [--json] [--xpu-smi <path>] [--timeout <seconds>]
       [--pid <pid,...>] [--probe] [--nvm] [--ignore-gpu-state] [--attach <path>]... [--trace <seconds>]
       [--verbose]
       xe-bug-report --version | -v
       xe-bug-report --help | -h

Options:
      --output <file>      The zip file to write (default: xe-bug-report-<UTC time>.zip in the current directory)
      --device <bdf,...>   PCI addresses (dddd:bb:dd.f) of the GPUs to include, comma-separated
      --minimal            Collect only the essentials, no samples
      --full               Also collect large and slow sources
      --samples <n>        Metric samples per GPU, 1 s apart (default: 5, 0 disables, at most 3600)
      --since <duration>   Time window of the kernel and event logs: <n>m, <n>h, <n>d or hours (1 minute to 365 days)
      --no-redact          Keep host names, user names, serial numbers and addresses
      --list               List the sources that would be collected and exit
      --json               Print the result as JSON
      --xpu-smi <path>     The xpu-smi executable (default: xpu-smi on PATH, then next to xe-bug-report)
      --timeout <seconds>  Seconds for the whole run (default: 600, 0 disables the deadline)
      --pid <pid,...>      Processes to describe: DRM device nodes open, container context, GPU libraries mapped, GPU environment, thread states (Linux; comma-separated)
      --probe              Check that each GPU completes a small memory fill; submits work to the GPU (Linux)
      --nvm                Copy the flash image of each GPU as the kernel exposes it; needs root (Linux)
      --ignore-gpu-state   Read every GPU even when the kernel log says it is failed or wedged (Linux)
      --attach <path>      A file or directory to include under attachments/ (repeatable; text is redacted, binary files are not)
      --trace <seconds>    Record a GPU event trace for 5 to 120 s while you reproduce the problem (trace-cmd as root; WPR elevated)
      --verbose            Log progress to stderr and list every source that was not collected completely
  -v, --version            Print the version and exit
  -h, --help               Print help
```

Examples:

```sh
# The default bundle in the current directory; use sudo on Linux for the full bundle.
sudo xe-bug-report

# A chosen file, one GPU only.
xe-bug-report --output gpu_debug.zip --device 0000:03:00.0

# A smaller bundle (no samples), and a larger one with extra tools.
xe-bug-report --minimal
sudo xe-bug-report --full --samples 10

# The kernel log of the last 30 minutes, across reboots (Linux).
sudo xe-bug-report --since 30m

# Show what would be collected, without collecting it.
xe-bug-report --list --full

# Also describe a process that uses the GPU (its loaded GPU libraries and thread states).
xe-bug-report --pid 4242

# Check that each GPU still completes the work it accepts (submits a small fill; Linux).
xe-bug-report --probe

# Copy the flash image of each GPU, per partition, with its SHA-256 (root; Linux).
sudo xe-bug-report --nvm

# Add a SPIR-V module and an IGC dump directory to the bundle.
xe-bug-report --attach kernel.spv --attach ./igc-dumps

# Use an xpu-smi that is not on PATH; machine-readable result.
xe-bug-report --xpu-smi /opt/intel/bin/xpu-smi --json

# Record the GPU tracepoints for 60 seconds while a hang is reproduced, then collect (Linux).
sudo xe-bug-report --trace 60

# What changed between a bundle from before an update and one from after it.
xe-bug-report diff before.zip after.zip
```

Windows, from an elevated prompt, with the last 24 hours of events:

```text
xe-bug-report.exe --since 24h --output C:\Temp\gpu_debug.zip
```

Windows, recording a GPU trace for 60 seconds while a hang or TDR is reproduced:

```text
xe-bug-report.exe --trace 60
```

`xe-bug-report diff <a.zip> <b.zip>` compares two bundles and prints what changed from `a` to `b`,
section by section, leaving out sections without a change:

- `bundle`: the xe-bug-report version, operating system, profile, devices and `xpu-smi` version of
  the manifests.
- `kernel`: the release and version (`system/uname.txt`), the words of the command line, the
  `filename`, `version`, `vermagic` and `srcversion` of the `xe` and `i915` modules, and the
  modprobe configuration.
- `module parameters`: each file of `kernel/xe-parameters/` and `kernel/i915-parameters/`. When
  either bundle has the directory only in part (without root), only the files both have are
  compared, and the section says so.
- `firmware`, `GPU runtime` and `operating system`: the lines of `kernel/firmware.txt`,
  `system/igsc.txt`, `system/gpu-runtime.txt`, `system/icd.txt`, `system/os-release` and, on Windows,
  `packages/umd-versions.txt`, `system/wmi-display-drivers.txt` and `system/os.txt`.
- `packages`: the version of each package of the package list.
- `environment`: the variables of `system/env.txt`.
- `check results`: the result lines of `results.txt`, matched with their measurements (times, sizes,
  percentages, process ids) masked, so a build that took 7 ms instead of 6 ms is not a change. The
  timeline and the activity sample differ in every pair of bundles and are not compared.
- `sources`: the sources whose status changed (`skipped -> collected`) or that only one bundle has;
  a directory one bundle recorded as one source and the other as files below it is one line.

A section lists at most 40 changes per entry. Nothing is written; reading a file that is not a zip,
or a zip without `manifest.json`, is an error (exit code 1).

Details of the options:

- `--output` names the archive. The default is `xe-bug-report-<YYYYMMDDTHHMMSSZ>.zip` (UTC time, no
  host name) in the current directory. An existing file is never overwritten: the run stops with
  `<path> already exists` and exit code 1. While running, the archive is written as
  `<output>.partial` and renamed into place when complete.
- `--device` takes PCI addresses (`dddd:bb:dd.f`, for example `0000:03:00.0`), comma separated. An
  address that is not an Intel GPU on this system is an error that names it. Without `--device`
  every Intel GPU is included. Device indices are not accepted.
- `--samples` is the number of metric samples per GPU, taken one second apart through
  `xpu-smi dump`. The default is 5, `0` disables sampling, the maximum is 3600. `--minimal` forces 0.
- `--since` limits the kernel log (Linux) and the event logs (Windows) to a window: `<n>m`,
  `<n>h`, `<n>d`, or a bare integer meaning hours; 1 minute to 365 days. Without it Linux collects
  the current and the previous boot, and Windows the last 72 hours. On Linux a window is read from
  the journal across reboots (`journalctl _TRANSPORT=kernel`), so `kernel/kmsg-prev-boot.txt` is not
  written; a window with no messages gives the one-line note "no kernel messages in the last
  <window>" and the file is still `collected`. The window is recorded as `since_minutes`.
- `--xpu-smi` names the `xpu-smi` executable. The default is `xpu-smi` on PATH, then next to
  `xe-bug-report` itself. If none is found, every `xpu-smi/*` source is skipped with the reason
  `xpu-smi not found` and everything else is still collected.
- `--pid` names processes to describe (Linux only; repeatable or comma-separated), for example the
  application that hangs or crashes on the GPU. For each one `processes/<pid>/` holds `status.txt`
  (command name, state, thread count, and the state and kernel wait channel of each thread, at most
  256), `gpu-fds.txt` (each open descriptor that is a DRM device node: the quoted path the process sees, its
  `major:minor` and the host `/dev/dri` node with the same number, flagged `name differs from host
  node` when the names differ, as after a container `--device` remap), `container.txt` (whether its
  mount namespace differs from the tool's; if it does, the `PRETTY_NAME` and `VERSION_ID` of the
  os-release file of its root, its GPU packages from the dpkg database or `rpm database not read`,
  the GPU Python distributions in `site-packages` and `dist-packages` under `/usr`, `/usr/local`,
  `/opt/*` (virtual environments, conda), `/opt/conda/envs/*` and the prefix of the process's own
  interpreter, read from the link text of `/proc/<pid>/exe` (`torch`, `vllm`,
  `intel_extension_for_pytorch` and the like, by name, version and the prefix it was found in), the `/dev/dri` entries it sees
  and `all capabilities` when its effective capability set is complete; read from
  `/proc/<pid>/root` with the container's own links resolved against it, nothing is run inside the container; a process that was only `chroot`ed, in the same mount namespace, is reported as the same as the tool), `environment.txt` (its GPU
  runtime variables, by the same allowlist as `system/env.txt`) and `libraries.txt` (the GPU runtime
  libraries mapped into it, from `/proc/<pid>/maps`). Device nodes are matched by their number and
  never opened. A process that is not running is an error that names it. Another user's process
  needs root: its descriptors, environment, libraries and wait channels are then `skipped` with that
  reason, file by file. On Windows the option is refused.
- `--probe` checks that each GPU still completes the work it accepts (Linux only; refused on
  Windows). It submits a 4 KiB memory fill to every Level Zero device and waits up to 5 seconds for
  it; when that completes and the device has a copy-only engine group (the blitter), the same fill
  runs there, since a copy engine can hang while the compute engine still works. All of it runs in
  a child process that is killed after 10 seconds; `devices/probe.txt` records the result per
  device: `ok`, `TIMEOUT` naming the compute or the copy engine (accepted but never completed, the
  state a GPU can be left in after a page fault), the failing call and its `ZE_RESULT_*` code, the
  step the child was in when it was killed or crashed, or `loader not found`. It is opt-in because
  it submits work to the GPU; without `--probe` nothing is submitted. It needs access to a render
  node (`device_access`). See [Hang safety](#hang-safety-and-signals).
- `--nvm` copies the flash image of each GPU (Linux only; refused on Windows; off in every profile,
  `--full` included). It copies what the kernel exposes without decoding it, so the format can
  differ between device families. The driver (`xe`, or `i915`) registers an auxiliary device
  `<driver>.nvm.<id>` below the GPU and the `mtd_intel_dg` module turns it into MTD devices: one
  for the whole flash and one per partition nested below it (on an Arc Pro B70: DESCRIPTOR, GSC,
  OptionROM and DAM). Each partition is copied from its read-only node `/dev/mtd<N>ro` to
  `dumps/<dev>/nvm-<partition>.bin` (a flash without partitions to `nvm-flash.bin`), and
  `dumps/<dev>/nvm.txt` lists each one with its name, size, the bytes read and their SHA-256, or why
  it was skipped. A partition is cut at 64 MiB (`truncated`), and one that would take the copies
  of a GPU past 128 MiB is skipped with that reason. Nothing is written to the flash. The nodes are
  `root`-only, so a normal user gets the row `skipped` with `needs root`; a GPU for which the
  kernel exposes no flash gets `nvm.txt` `skipped` with the reason. The reads go through the GPU's
  flash controller, so the row is skipped like the other driver reads when the GPU is `failed`;
  the row has a guard group of its own. The archive is flushed to disk before the copy, which runs
  after every source that only reads. The flash reads at about 2 MB/s (measured on an Arc Pro B70:
  5.3 MiB in 2.7 s), so the row has 180 seconds and the reads are not subject to the 5 second limit
  of other file reads. Each partition is read up to 64 MiB or what is left of the 128 MiB total,
  whichever is smaller, so the total is a hard limit. After 150 seconds no further partition is
  started: the rest are listed in `nvm.txt` as `skipped` with that reason, and `nvm.txt` and the
  partitions already read are always written.
- `--ignore-gpu-state` reads every GPU even when the kernel log says it is failed or wedged (Linux
  only; accepted and without effect on Windows). By default the sources that go through a failed or
  wedged GPU are skipped with the reason, because reading it can hang or crash the host; see
  [GPU state](#gpu-state). Use it when the host is set up to survive that (no `panic_on_warn`, a
  GPU you are about to reset anyway) and the files of the failed GPU are what you are after.
- `--attach` adds a file or directory to the bundle as `attachments/<n>-<name>/` (`<n>` counts the
  `--attach` options from 1; repeat the option for more). A directory is copied with its
  subdirectories (16 levels deep). Only regular files are copied: symbolic links inside a directory
  are listed as `skipped` and never followed, so nothing outside the given path is read, and FIFOs
  and device nodes are never opened. A file over 16 MiB is skipped; all attachments together hold
  at most 256 files and 64 MiB, and what does not fit is recorded with the reason. Text files (UTF-8
  without NUL bytes) are redacted like every other text; anything else is stored as it is. Each
  file has its own manifest entry. A path that does not exist is an error that names it. Works on
  Linux and Windows.
- `--trace` records a GPU event trace for the given number of seconds (5 to 120) before the
  collection starts. Reproduce the hang, TDR or stutter while it records; stderr says when the
  recording starts and stops, and Ctrl+C ends the recording early instead of ending the run. The
  bundle gets `tools/gpu-trace.txt` (the recorder's calls, their output and how long it recorded)
  and the trace:
  - Linux: `tools/gpu-trace.dat`, from `trace-cmd` (needs root and `trace-cmd` installed): the
    `xe`, `i915`, `gpu_scheduler`, `dma_fence` and `drm` tracepoints the kernel has, and
    `sched:sched_switch`, recorded into the kernel's ring buffer (256 MiB split between the CPUs, so
    the newest events are kept when it fills). `trace-cmd reset -b` always runs afterwards, so
    tracing is left off and the ring buffer is back at the size it had before (a plain reset would
    keep the 256 MiB; a buffer the kernel had not grown yet goes to its expanded size, as after
    any other first use). Open it with `trace-cmd report` or KernelShark. i915's request-level
    events need a kernel built with `CONFIG_DRM_I915_LOW_LEVEL_TRACEPOINTS`.
  - Windows: `tools/gpu-trace.etl`, from Windows Performance Recorder with the built-in `GPU`
    profile and the `Video` profile at its light detail level (needs an elevated prompt), for
    GPUView or Windows Performance Analyzer. The `GPU` profile also records system calls, context
    switches and their stacks, so the size follows how busy the system is more than the duration:
    an idle desktop adds about 1.5 MiB a second after the first 110 MiB (120 s stay under the
    archive limit), a busy one can pass 512 MiB in 15 s. A `wpr -stop` that fails is followed by
    `wpr -cancel`, so no session is left recording.

  Without root (Linux) or an elevated prompt (Windows) both rows are `skipped` with that access,
  and a line on stderr says that no trace is recorded before the collection starts. A trace larger
  than 512 MiB is not put in the archive: it is kept next to it as `<output>` with the extension
  `.dat` or `.etl`, and the log says so. `--timeout` is extended by the recording time and four
  minutes for the recorder to start and stop.
- `--timeout` is the number of seconds for the whole run (default 600, `0` disables the deadline).
- `--json` prints the result as JSON on stdout instead of the report (below), and nothing else: the
  per-access breakdown is then only in the manifest (`gate` and `reason`).
- `--verbose` logs progress to stderr and adds a `Not complete:` list (state, path, reason of every
  source that was not collected completely) to the report.

Output. On success one report goes to stdout and nothing goes to stderr (except with `--verbose`):

```text
Wrote xe-bug-report-20261110T163000Z.zip (712.8 KiB)
  53 sources: 39 complete, 6 partial, 8 not collected
  checks (results.txt):
    tools/level-zero.txt: 1 devices on 1 drivers; Sysman: ZE_RESULT_SUCCESS, 1 devices
    tools/level-zero-build.txt: 0000:03:00.0: built in 52 ms, native binary 6.1 KiB, kernel created
    tools/opencl-build.txt: 0000:03:00.0 on Intel(R) OpenCL Graphics: built in 410 ms, binary 6.3 KiB, kernel created
  needs root: 4 not collected, 2 partial
  needs root or CAP_SYS_ADMIN: 1 not collected, 4 partial
  other reasons: 3 not collected
Re-run with sudo for the full bundle.
Details: unzip -p xe-bug-report-20261110T163000Z.zip manifest.json (or run with --verbose)
```

A `partial` source is in the archive but incomplete (size cap, or some files denied); a `not
collected` one is absent (skipped, timed out or failed; the totals line then ends with, for example,
`(1 timed out, 1 failed)`). The `needs` lines and the hint are described under
[Access required](#access-required); `other reasons` counts sources that are absent, unsupported or
withheld. The `checks` lines are the `result:` lines at the top of the check files (the Level Zero
enumeration, metrics and compile checks, the OpenCL checks, the probe, the display session, the
activity sample and the others that have them), each cut at 160 characters; the bundle keeps them
whole in `results.txt`. A complete run prints only the first two lines and the checks. With
`--verbose` the `Not complete:` list comes before the `Details:` line, which then has no hint.

With `--json`, stdout is the result object, and on failure an error object (exit code 1):

```json
{
    "status": "OK",
    "file": "gpu_debug.zip",
    "collected": 39,
    "truncated": 6,
    "skipped": 8,
    "timed_out": 0,
    "failed": 0,
    "bytes": 729907
}
```

```json
{
    "errno": 1,
    "error": "gpu_debug.zip already exists"
}
```

Non-UTF-8 file names are converted lossily, so the JSON is always valid.

## Configuration file

When tools live outside PATH (an `xpu-smi` in `/opt`, `iclg` from a crash-log package), say where
once in `~/.config/xe-bug-report/config` (`$XDG_CONFIG_HOME/xe-bug-report/config` when that is
set; `%APPDATA%\xe-bug-report\config` on Windows). The file is optional and read only when it
exists:

```ini
[tools]
xpu-smi = /opt/intel/xpu-smi/bin/xpu-smi
iclg = /opt/intel/crashlog/iclg

[search]
# Searched, in order, for every tool without its own line, before PATH.
dir = /opt/intel/oneapi/bin
```

- `[tools]` names one executable per tool, by the command name the sources use (`xpu-smi`, `iclg`,
  `lspci`, `clinfo`, `vulkaninfo`, ...). A relative path is taken from the file's directory. An
  entry that is not an executable file is warned about and the tool is looked up as usual. A tool
  found through the file is started with its full path as `argv[0]`, since some (`icpx`) find
  their installation from it.
- `[search]` adds directories with `dir = <directory>`, one per line.
- Lines are `name = value`, `[section]` or comments starting with `#` or `;`. The value is the rest
  of the line (no trailing comments, so paths may hold `#`); one pair of surrounding quotes is
  removed. Unknown sections are ignored with a warning, so newer files still work.
- `--xpu-smi` still wins over the file. The file decides which programs run, so it is not used
  when users other than its owner may write to it, or when it belongs to anyone but the user
  running `xe-bug-report`, root, or (under sudo) the user who ran sudo. On Windows the same holds
  for its access list: only the user, Administrators, SYSTEM and TrustedInstaller may own it or
  write to it. A broken or untrusted file stops the run with exit code 1.
- `sudo` usually switches to root's home directory, so `sudo xe-bug-report` reads
  `/root/.config/xe-bug-report/config`. To use your own, keep the variables:
  `sudo --preserve-env=HOME,XDG_CONFIG_HOME xe-bug-report`.
- `system/env.txt` records where each diagnostic tool was found, so the bundle shows the result.

## Profiles

The profile of a source is the smallest profile that includes it.

| Profile | Selected by | Contents |
|---|---|---|
| `minimal` | `--minimal` | The essentials: versions, kernel log of the current boot, PCI identity and link state, device sysfs attributes, the package list, `xpu-smi` discovery. No samples. |
| `default` | no flag | `minimal` plus host layout, previous-boot log, debugfs, PCI detail, per-device `xpu-smi` queries and samples. |
| `full` | `--full` | `default` plus large or slow sources: the GuC log, the system log, the full `clinfo` dump, the memory limits and the crash reports of GPU runtime crashes on Linux; the display class registry, `dxdiag` and the raw System event log on Windows. |

Large captures are opt-in. A source that can grow past 1 MiB is in `full`, or is cut to its last
(or first) 1 MiB in the smaller profiles, with three exceptions kept in every profile: the kernel
logs and the device coredumps and i915 error state (which exist only after a hang), the evidence of
a crash or hang; and the files `xpu-smi` writes into an output directory (the management controller,
crash and RAS logs), capped at 64 MiB each. `--trace` and `--attach` add their files only when given.

`--minimal` and `--full` cannot be combined. `--list` prints the sources the chosen options would
collect.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | The archive was written, whatever was skipped. Also `--list`, `--help`, `--version`, and a `diff` that read both bundles, whether they differ or not. |
| 1 | Invalid arguments, a `--device` that is not present, a `--pid` that is not running, an `--attach` path that does not exist, an output file that already exists or cannot be created, or a write failure. No archive was written. An output that exists or cannot be created fails before anything is recorded; a write that fails later, after a `--trace` over 512 MiB, leaves that trace next to the output path. For `diff`: a bundle that cannot be read. |
| 124 | The backstop fired: the collection did not finish 60 seconds after the `--timeout` deadline. No archive is left behind (a trace over 512 MiB kept next to the output path stays). |

## Use cases

[docs/use-cases.md](docs/use-cases.md) maps what the GPU is used for (compute with Level Zero,
OpenCL or SYCL, metrics, media, 3D, display, telemetry, errors, hangs, virtualisation) to the layers
of the stack each use needs. For every layer it names the owner and where to report a problem, the
commands that check it by hand on Linux and Windows, and the bundle files that record it, so a
report can go to the right project and a missing piece of the stack shows as a missing file.

## What is collected

Each row is one source. `<dev>` stands for a PCI address written with `-` instead of `:` (for
example `0000-03-00.0`), once per selected GPU; `<bridge>` for an upstream PCI bridge of the GPU.
`--list` prints the same table for the options you give it, with the real device names. The
columns are the ones `--list` prints: `PROFILE`, `NEEDS` (the access gate, see
[Access required](#access-required); `-` means none), `PATH` and `WHY`.

### Linux

| Profile | Needs | Path | Why |
|---|---|---|---|
| minimal | - | `xpu-smi/version.txt` | build provenance and the Level Zero loader in use |
| minimal | - | `system/os-release` | Distribution identification. |
| minimal | - | `system/uname.txt` | Kernel release and machine type. |
| minimal | - | `system/cmdline` | Kernel command line. |
| minimal | - | `system/modules` | Loaded kernel modules. |
| default | - | `system/cpuinfo` | Host CPU model and features, one block per kind of CPU. |
| default | - | `system/meminfo` | Host CPU, memory and interrupt layout. |
| default | - | `system/interrupts` | Host CPU, memory and interrupt layout. |
| default | sys_admin | `system/iomem` | Host CPU, memory and interrupt layout. |
| default | sys_admin | `system/mtrr` | Memory type ranges the firmware set up. |
| default | - | `system/pci-devices` | PCI devices, BARs and IRQs as the kernel lists them. |
| minimal | - | `system/clocks.txt` | Realtime, monotonic and boot clocks read together, suspends this boot and the local UTC offset. |
| minimal | - | `system/env.txt` | Environment variables that change GPU runtime behaviour. |
| minimal | - | `system/id.txt` | Which user, groups and capabilities the collection ran with. |
| minimal | - | `system/container.txt` | Whether the collection ran inside a container. |
| default | - | `system/virt.txt` | Virtualisation the host runs under. |
| default | - | `system/virt-container.txt` | Container runtime the collection ran under. |
| minimal | - | `system/state.txt` | Kernel taint flags, driver build, suspend counters and crash handling. |
| full | - | `system/memory-limits.txt` | Memory pressure, huge pages and the locked memory limit. |
| default | - | `system/icd.txt` | OpenCL, Vulkan and EGL drivers and layers the loaders will find. |
| default | - | `system/umd-config.txt` | Driver configuration overrides and shader and compiler cache state. |
| minimal | - | `system/security.txt` | Kernel and LSM settings that restrict GPU and log access, and Secure Boot. |
| default | root | `system/selinux-denials.txt` | SELinux denials of GPU device access from the audit log. |
| minimal | - | `system/wsl.txt` | The WSL GPU path: /dev/dxg and the Windows driver package's Linux libraries. |
| minimal | - | `system/dev-dri.txt` | Ownership and permissions of the GPU device nodes. |
| minimal | - | `system/dmi.txt` | Platform vendor, model and BIOS version. |
| default | root | `system/smbios.txt` | BIOS, board, PCI slot, memory module and IPMI data from the SMBIOS table, without serial numbers. |
| minimal | root | `system/dmi-serials/` | Platform serial numbers and UUID; omitted while redacting. |
| minimal | - | `system/ldconfig.txt` | Which GPU runtime libraries the loader can find. |
| minimal | - | `system/gpu-runtime.txt` | Exact compute runtime versions: ocloc and the files the GPU runtime libraries resolve to. |
| minimal | - | `system/numa.txt` | NUMA nodes, huge pages and the NUMA placement of each GPU. |
| minimal | - | `system/iommu.txt` | IOMMU units, boot options and group types of the host. |
| minimal | kernel_log | `kernel/kmsg.txt` | Kernel log of the current boot, with driver and GPU messages. |
| default | kernel_log | `kernel/kmsg-prev-boot.txt` | Kernel log of the previous boot, for crashes and hangs. |
| default | kernel_log | `kernel/gpu-history.txt` | Kernel events of each GPU over the last 30 days: page faults, resets, timeouts, wedged, PCI error recovery. |
| minimal | - | `kernel/modinfo-xe.txt` | Version and parameters of the xe kernel driver. |
| default | - | `kernel/modinfo-i915.txt` | Version and parameters of the i915 kernel driver. |
| minimal | - | `kernel/config.txt` | Kernel build configuration for the GPU driver, debug checks and IOMMU. |
| default | - | `kernel/modprobe-config.txt` | modprobe options and blacklists for the GPU modules, and the xe configfs state. |
| default | - | `kernel/dkms.txt` | Out-of-tree kernel modules. |
| default | - | `kernel/firmware.txt` | GPU firmware the drivers request and whether each is installed; the firmware blobs installed. |
| default | root | `kernel/xe-parameters/` | Current xe driver module parameters. |
| default | root | `kernel/drm-debug.txt` | DRM debug message mask. |
| minimal | - | `devices/<dev>/power.txt` | Runtime power state of the GPU and its bridges, read before anything wakes it. |
| minimal | root | `devices/<dev>/sysfs/` | PCI, link, frequency, engine and SR-IOV attributes from sysfs. |
| minimal | - | `devices/<dev>/links.txt` | Driver binding, IOMMU group, parent function and virtual functions of the device. |
| minimal | - | `devices/<dev>/bars.txt` | BAR addresses and sizes, and the sizes a resizable BAR accepts. |
| minimal | - | `devices/<dev>/iommu.txt` | IOMMU group, translation type and reserved regions of the device. |
| default | - | `devices/<dev>/display.txt` | Display connectors with status, modes and a decoded EDID without serial number. |
| default | root | `devices/<dev>/debugfs/` | Driver internals: engines, topology, firmware and GuC state, memory managers, display. |
| full | root | `devices/<dev>/guc-log/` | GuC firmware log of each GT (up to 4 MiB each). |
| minimal | root | `dumps/<dev>/` | Device coredumps and the i915 error state the driver captured after a hang or crash. |
| default | root | `dumps/<dev>/pmt-crashlog*.txt` | Identity and state of each firmware crash log region. |
| default | root | `dumps/<dev>/pmt-crashlog*.bin` | Raw firmware crash log regions of the platform telemetry interface. |
| default | root | `dumps/<dev>/pmt-telem*.txt` | Guid, size and offset of each platform telemetry region. |
| default | root | `dumps/<dev>/pmt-telem*.bin` | Raw telemetry regions of the platform telemetry interface; decode with the region's guid. |
| minimal | root | `devices/<dev>/ras-counters.json` | Error counters of the device from the kernel's drm-ras interface. |
| minimal | - | `system/platform-devices.txt` | Management engine firmware, flash partitions, telemetry regions and perf events. |
| default | - | `system/power.txt` | Power supplies, platform profile, power limits, temperatures and CPU governor. |
| default | root | `system/drm-clients.txt` | Processes that hold the GPU open and their memory and engine use. |
| default | - | `system/display-session.txt` | Login sessions (type, desktop, seat, state) and the process that holds DRM master on each GPU. |
| default | - | `system/gpu-activity.txt` | Two readings 2 s apart: each GT's frequency, idle residency and throttle reasons, and each client's engine use. |
| default | root | `system/igsc.txt` | GSC firmware, firmware data and option ROM versions of each discrete GPU. |
| default | root | `system/bmc-info.txt` | Firmware version and capabilities of the baseboard management controller. |
| default | root | `system/bmc-clock.txt` | The controller's clock, to relate its event log dates to the host's. |
| default | root | `system/bmc-sel.txt` | System event log of the baseboard management controller; --since does not filter it. |
| default | root | `system/bmc-sensors.txt` | Temperature, power and fan sensors of the baseboard management controller. |
| default | root | `system/bmc-fru.txt` | Field replaceable unit inventory (serial numbers, asset and service tags, Extra fields and GUIDs are redacted). |
| minimal | root | `processes/<pid>/` | GPU device nodes, container context, libraries, runtime environment and thread wait states of a process (--pid). |
| default | - | `pci/lspci-nn.txt` | PCI devices with numeric ids. |
| default | - | `pci/lspci-tree.txt` | PCI topology as a tree. |
| minimal | sys_admin | `pci/<dev>/link-chain.txt` | Link speed, width, error counters, power state and ACS of the GPU and every bridge above it. |
| minimal | sys_admin | `pci/<dev>/lspci-vvv-<dev>.txt` | PCI capabilities, link state and errors of the GPU. |
| default | sys_admin | `pci/<dev>/lspci-vvv-<bridge>.txt` | PCI capabilities and link state of an upstream bridge. |
| default | sys_admin | `pci/<dev>/lspci-xxxx.txt` | Raw PCI configuration space, including extended capabilities, without the serial number. |
| minimal | - | `packages/dpkg.txt` | Installed GPU-related Debian packages. |
| minimal | - | `packages/rpm.txt` | Installed GPU-related RPM packages. |
| minimal | - | `packages/pacman.txt` | Installed GPU-related Arch Linux packages. |
| default | - | `packages/repositories.txt` | Package repositories the driver and libraries were installed from. |
| default | - | `packages/apt-origin.txt` | The repository each installed GPU-related Debian package came from. |
| default | - | `packages/dnf-origin.txt` | The repository each installed GPU-related RPM package came from. |
| default | - | `packages/pacman-origin.txt` | The repository each installed GPU-related Arch package came from, and the AUR ones. |
| default | - | `packages/dpkg-log.txt` | Recent Debian package installs and upgrades. |
| default | - | `packages/apt-history.log` | Recent apt transactions. |
| default | - | `packages/rpm-last.txt` | RPM packages by install time. |
| default | - | `packages/pacman-log.txt` | Recent pacman installs and upgrades of GPU-related packages. |
| full | kernel_log | `system/syslog` | Host system log. |
| full | device_access | `tools/clinfo.txt` | OpenCL platforms and devices. |
| default | device_access | `tools/clinfo-list.txt` | OpenCL platforms and devices, one line each. |
| default | device_access | `tools/clinfo-limits.txt` | Largest single allocation and global memory size of each OpenCL device. |
| default | device_access | `tools/vainfo.txt` | Video acceleration driver, version and supported profiles. |
| default | device_access | `tools/vpl-inspect.txt` | VPL implementations the dispatcher finds: library, acceleration mode, API version, device. |
| full | device_access | `tools/vpl-inspect-caps.txt` | Decoder, encoder and VPP capabilities of each VPL implementation. |
| default | device_access | `tools/level-zero.txt` | Level Zero drivers, devices, IP versions and Sysman state; the loader's driver search log. |
| default | device_access | `tools/level-zero-metrics.txt` | Level Zero metric groups, and whether a metric streamer and a query pool open; the runtime's metrics log. |
| default | device_access | `tools/opencl-build.txt` | Whether each GPU's OpenCL driver builds a small kernel from source: build log, time and binary size. |
| default | - | `tools/oneapi-logs.txt` | The oneAPI loader logs of the invoking user, listed by name, size and time, not copied. |
| default | device_access | `tools/level-zero-build.txt` | Whether the graphics compiler builds a small kernel for each device: build log, time and native binary size. |
| default | device_access | `tools/vulkaninfo.txt` | Vulkan loader, drivers and devices. |
| default | device_access | `tools/eglinfo.txt` | EGL and OpenGL renderer and driver version per platform. |
| default | device_access | `tools/sycl-ls.txt` | SYCL platforms and devices. |
| default | device_access | `tools/sycl-ls-trace.txt` | sycl-ls with SYCL_UR_TRACE=1: how Unified Runtime discovered its adapters and devices, and why one is missing. |
| default | device_access | `tools/intel_gpu_top.txt` | GPU devices and render nodes as the monitoring tool sees them. |
| default | - | `tools/unitrace-version.txt` | Version of the Level Zero, OpenCL and SYCL application tracer. |
| default | - | `tools/icpx-version.txt` | Compiler version. |
| default | - | `tools/coredumpctl.txt` | Recent user-space crashes (time, process, signal, program name). |
| full | - | `tools/coredump-*.txt` | Crash reports with stack traces of recent crashes in the GPU runtime libraries. |
| default | root | `tools/active-traces.txt` | Trace buffers already recording GPU events or running a tracer, with the tail of each. |
| minimal | root | `tools/gpu-trace.txt` | The trace-cmd calls of --trace, their output and how long the recording ran. |
| minimal | root | `tools/gpu-trace.dat` | Tracepoints of the GPU drivers, scheduler and fences recorded by --trace. |
| minimal | device_access | `xpu-smi/discovery.json` | Devices as the driver reports them. |
| default | device_access | `xpu-smi/topology.txt` | GPU, NIC and CPU affinity matrix. |
| default | root | `xpu-smi/<dev>/discovery.json` | Detailed properties of the device. |
| default | device_access | `xpu-smi/<dev>/stats.json` | Current power, temperature, clocks and memory. |
| default | device_access | `xpu-smi/<dev>/config.txt` | Frequency, power, scheduler and standby settings. |
| default | device_access | `xpu-smi/<dev>/health.json` | Component health status. |
| default | device_access | `xpu-smi/<dev>/ps.json` | Processes using the device, as the driver reports them. |
| default | device_access | `xpu-smi/<dev>/ras-counters.csv` | RAS error counters as the query fields report them. |
| default | device_access | `xpu-smi/raslog/` | Hardware RAS error records (CPER) of all devices. |
| default | root | `xpu-smi/<dev>/crashlog/` | Firmware crash log records. |
| default | root | `xpu-smi/<dev>/amc-crash/` | Crash logs of the card's management controller. |
| default | root | `xpu-smi/<dev>/amc-gpu-crash/` | GPU crash logs read through the management controller. |
| default | root | `xpu-smi/<dev>/amc-telemetry/` | Bulk telemetry read through the management controller. |
| default | root | `xpu-smi/<dev>/amc-trace/` | System trace log of the card's management controller. |
| default | device_access | `xpu-smi/<dev>/samples.csv` | Metric samples taken one second apart. |
| minimal | - | `attachments/<n>-<name>/` | A file or directory given with --attach; text is redacted, binary files are not. |
| minimal | root | `dumps/<dev>/nvm*` | Flash image of the GPU as the kernel exposes it, per partition, with its SHA-256 (--nvm). |
| minimal | device_access | `devices/probe.txt` | Whether each GPU completes a small memory fill (--probe; submits work to the GPU). |
| minimal | - | `system/gpu-states.txt` | The state of each GPU as the kernel log and PCI config space show it, at the end of the run. |
| minimal | kernel_log | `kernel/kmsg-during.txt` | Kernel messages logged while the collection ran: how the host reacted to it, not the cause. |

Notes on the Linux table:

- `packages/rpm.txt` and `packages/rpm-last.txt` exist only where `rpm` is installed;
  `packages/dpkg.txt` only where `dpkg-query` is; `packages/pacman.txt` and
  `packages/pacman-log.txt` only where `pacman` is. A missing tool is "not installed", never "needs
  root". The same holds for the user-mode tools `vulkaninfo`, `eglinfo`, `sycl-ls`, `intel_gpu_top`,
  `icpx`, `vpl-inspect` and `coredumpctl`: a row exists only where the tool is on PATH. `clinfo` and `vainfo` always
  have a row.
- `packages/apt-origin.txt` exists only where `dpkg-query` and `apt-cache` are installed,
  `packages/dnf-origin.txt` only where `dnf` is and `packages/pacman-origin.txt` only where `pacman`
  is.
- `system/igsc.txt` exists only where `igsc` is installed, and the `system/bmc-*.txt` rows only where
  `ipmitool` is.
- `system/selinux-denials.txt` exists only where SELinux is active, and `system/wsl.txt` only in a
  WSL 2 guest (`/dev/dxg` or `/usr/lib/wsl` present).
- `xpu-smi/<dev>/crashlog/` exists only where `iclg` is installed.
- `attachments/<n>-<name>/` exists once per `--attach`, whatever the profile, after the xpu-smi
  views (on Windows as well, where it is the last row; on Linux `devices/probe.txt`,
  `system/gpu-states.txt` and `kernel/kmsg-during.txt` follow it).
- `kernel/kmsg-during.txt` is the last row on Linux. It holds the kernel messages logged since the
  collection started, from `/dev/kmsg` (the records after the newest one it held at the start) or,
  when that cannot be read, from the journal of this boot (`journalctl -k -b 0 --since=@<start>`,
  cut at the start time to the microsecond). Its first line, `result: <n> GPU error lines while
  collecting`, counts the lines that pass the error test of `kernel/kmsg-extract.txt`, every one of
  them: not the context lines around them and not its limit on how many are listed. The entry shows
  what the collection itself provoked (for example the `--probe` fill), so read it as a reaction to
  the collection, not as the cause of the problem under investigation. The timeline lists its lines
  once: those that `kernel/kmsg.txt` has too are left out.
- `xpu-smi/<dev>/samples.csv` is absent with `--minimal` or `--samples 0`.
- With `--since` the previous-boot row is replaced: `kernel/kmsg.txt` covers the window across
  reboots, with a `-- next boot --` line where one begins.
- `kernel/kmsg.txt` and `kernel/kmsg-prev-boot.txt` from the journal carry both clocks on each line:
  `[  1.549907] 2026-12-07T13:58:59.380Z message`, the printk stamp as `dmesg` shows it, then the
  wall-clock time in UTC that the journal recorded (`journalctl -o json`). The printk stamp stops
  while the host is suspended, so only the second one can be compared with other logs. Read from
  `/dev/kmsg` (no journal), a line has the printk stamp only; `system/clocks.txt` holds the clocks
  read together at collection (realtime, monotonic, boottime, and the number of suspends), from
  which the wall-clock time can be worked out.
- `kernel/kmsg-extract.txt` (and `kernel/kmsg-prev-boot-extract.txt`) are written next to the kernel
  logs from the same text: the GuC, HuC, DMC and GSC firmware lines, then the first 200 and the last
  200 lines that report an error, warning, hang, reset, IOMMU or PCIe error, or a SIGID, each with two
  lines of context. Only lines of the GPU stack count: lines of the `xe` and `i915` drivers, DRM, the
  GPU firmware, the GPU's management engine and telemetry parts, or lines that name the PCI address
  of a selected GPU or of a bridge above it. Firmware loads and warnings of other devices (Wi-Fi,
  Bluetooth, the keyboard controller) are left out; oopses, call traces, hung tasks, machine checks
  and IOMMU faults are kept for any device, since a GPU hang often surfaces there first. Read these
  first; a noisy boot cannot push the first error out of them. They are entries of the kernel log
  sources and have no row of their own in `--list`.
- `kernel/gpu-history.txt` is the history of each GPU's kernel messages over the last 30 days (the
  `--since` window when it is longer, up to 3650 days), across reboots. The journal tags a message with
  the device that printed it, so one `journalctl` run with a match per GPU and per bridge above it
  answers without reading the whole journal; the run reads the newest 32 MiB of it. A bridge's lines
  count for every selected GPU below it, even when the recovery the bridge reports was for another
  device behind the same bridge. The messages are sorted into `page-fault`, `cat-error`, `job-timeout`,
  `engine-reset` (one engine), `gpu-reset` (the whole chip), `coredump`, `wedged`, `pci-recovery`,
  `guc-failure` (GuC load, init or communication) and `driver-load` (a second run finds the
  `Initialized xe` and `Initialized i915` lines, which carry no device); a `SIGID=<n>` is counted by
  number, with no meaning attached. The file starts with a `result:` line (events, GPUs, boots, days,
  and what is flagged), then a count per GPU, UTC day and kind, the episodes (events of one GPU less
  than 60 s apart, driver loads left out), and the matched lines, the newest 1 MiB of them (8 MiB with
  `--full`), oldest first. Flagged are `wedged`, `pci-recovery` and `error-without-fault` (a job
  timeout, engine or GPU reset or GuC failure in an episode with no page fault or CAT error before
  it), each with the GPU and the UTC date. The line also appears in `results.txt`. If the driver load
  search cannot run (too little time left, or `journalctl` has no pattern support), the file says so
  and the other kinds are unaffected.
- `system/smbios.txt` needs `root`: the kernel's copy of the SMBIOS table is readable by root only, so a
  normal user gets the row skipped with `needs root`. The tool decodes the table itself (no `dmidecode`):
  BIOS, system, baseboard, chassis, processors, PCI slots with the slot's own width and PCI address (a
  link that trained narrow in a narrowly wired slot is not a fault), memory arrays and modules (an empty
  slot is `Size: none`), and the IPMI interface; other types are listed by number. Serial numbers, asset
  tags and the UUID are never read from it. The file ends with the installed memory and MemTotal. A
  module whose size the table says is unknown is not counted: the sum is followed by `(K modules of
  unknown size)` and the module's own block says `Size: unknown`. A table over the 1 MiB read cap is
  cut, and the file says so in its last line.
- `system/dmi-serials/` is an identifying source: it holds platform serial numbers and is skipped
  while redacting; use `--no-redact` to collect it.
- `xpu-smi/<dev>/discovery.json` needs `root`: without it `xpu-smi` cannot read the DMI tables and
  can crash. The row is then `truncated` with that gate; a child killed by a signal is `failed` and
  the reason names the signal (for example `killed by signal 11 (SIGSEGV)`).
- `xpu-smi/<dev>/ras-counters.csv` is skipped as "not supported by this xpu-smi build" while the installed
  `xpu-smi` does not know the `ras.*` and `ecc.errors.*` query fields; `xpu-smi/raslog/` likewise
  on an `xpu-smi` without that subcommand.
- `xpu-smi/<dev>/amc-*/` hold the files `xpu-smi amc --file` reads from the card's management
  controller (types 1 to 4: crash logs, system trace, GPU crash logs, bulk telemetry), each saved as
  a binary `amc-*.bin`, stored as written, not redacted. They need `root`: a normal user gets `skipped` with `needs root`. A card with
  no management controller gives `skipped`, "no management controller on this card"; a controller
  with no data of a type gives an empty file; an `xpu-smi` without the `amc` subcommand gives
  "not supported by this xpu-smi build". Each transfer is given 120 s. `xpu-smi` prints "No AMC
  devices found or enumeration failed." for both cases, so an enumeration failure on a card that
  has a controller also shows as "no management controller on this card". The rows share the
  device's guard group, so a timeout there skips the device's later `xpu-smi` rows (the samples)
  with the timeout reason.
- `devices/<dev>/ras-counters.json` is read from the kernel's `drm-ras` generic netlink interface
  (read only; counters are never cleared). It is skipped with "kernel has no drm-ras interface"
  where the kernel lacks it.
- `devices/<dev>/sysfs/` covers both driver layouts: the `xe` attributes under `tile*/gt*/`
  (frequencies, throttle reasons, idle residency, engine scheduling settings) and `device/`
  (`survivability_mode` and the `survivability_info/` values, late-binding firmware versions), and
  the `i915` ones under `drm/card*/` (`gt_*_freq_mhz`, `gt/gt*/` with the `rps_*` frequencies,
  `throttle_reason_*` and RC6 residency, and `engine/*/` with the heartbeat, preemption and timeslice
  settings).
- `dumps/<dev>/` holds the device coredumps (`devcoredump-<n>.txt`, `xe`) and, for an `i915` device,
  `i915-error-state.txt`: the GPU error state i915 saves at the first hang (`drm/card*/error`), its
  counterpart of a devcoredump. Reading it does not clear it; when the driver holds no error state
  the file is not written. Both are readable by root only.
- `dumps/<dev>/devcoredump-index.txt` lists the coredumps the kernel holds for an `xe` device (entry
  name, size, creation time and age) and counts those the kernel log says were created this boot
  and are not present. A created line is logged before the dump is registered, and the kernel drops
  a dump when devcoredump is disabled or the device already has one, so it is not always an
  expired dump. The kernel keeps one coredump per device and deletes it after a fixed time or when
  it is released, so collect soon after a hang. As of Linux 7.4 the generic timeout is 5 minutes
  (`DEVCD_TIMEOUT`) and `xe` asks for 1 hour. The creation time is the `Snapshot time` of the dump
  header, else the stamp of the "Xe device coredump has been created" line, converted with the
  clocks of the run; that stamp does not count time suspended, so after a suspend it can be later
  than the real time (the index says so). With the kernel log unreadable the index lists the
  present dumps and says it cannot count the others. i915 logs no such line, so only its error
  state is collected.
- `dumps/<dev>/pmt-crashlog*` and `pmt-telem*` are read through the platform telemetry driver
  (`intel_vsec`), not the GPU driver, so they have a guard group of their own: a region read that
  does not return skips only these rows, not the device's other rows. On an Arc Pro B70 with a 7.2.8 test
  kernel, reading a crash log region oopsed in `intel_pmt_read` (stock 7.3.8 reads it); the `.txt`
  part is read first. Each `.bin` is capped at 1 MiB. As a normal user the `.bin` rows are skipped
  (`needs root`) and the `.txt` rows are skipped by the same gate.
- `devices/<dev>/power.txt` is read before any other attribute of the device. Reading a frequency,
  an idle residency or a temperature can wake a runtime-suspended GPU, after which its power state
  would always read `active`; this file is the state the device was in.
- `pci/<dev>/link-chain.txt` lists the link speed, width, error counters and power state of the GPU
  and of every bridge up to the root port. The GPU often sits behind an on-board switch, so the
  endpoint's own link files say little; the upstream port holds the link that was trained. A link
  joins two ports (the GPU and the downstream port above it, the upstream port of the switch and the
  root port), so the maximum shown is the lower of the two ports' maxima, and a link is marked only
  when it trained below that. A GPU can lower its link at idle, so a marked link needs a loaded
  sample before it is called a fault.
  Each hop also gets an `ACS:` line (the Access Control Services capability and control bits, from
  the extended configuration space) and the file ends with a `p2p:` line naming the hops that
  redirect peer-to-peer traffic (request or completion redirect enabled; egress control shows in
  the `ctl` bits but is not counted) and the hops whose state is unknown. Without `sys_admin` the
  kernel stops the config read after the first 64 bytes, so the link lines are still complete and
  only the ACS lines say `needs root`; that is why the row shows truncated for a normal user. A
  hop whose extended space reads all ones (powered off) is `unreadable`, and a conventional PCI
  device has no extended space.
- `devices/<dev>/bars.txt` decodes the BARs the kernel assigned and which sizes a resizable BAR
  accepts (a BAR of 256 MiB on a GPU with more VRAM means resizable BAR or above-4G decoding is off).
  `devices/<dev>/iommu.txt` gives the IOMMU group, its translation type (for example `DMA-FQ`), its
  members and reserved regions.
- `devices/<dev>/display.txt` lists the connectors of the GPU and, for each connected one, the mode
  list and a decoded EDID. The EDID is decoded by the tool and only model-level fields are written
  (manufacturer, product code, year, size, display name, supported timings, range limits, which
  extensions it has). The monitor's serial number, the week of manufacture and free-text descriptors
  are never copied.
- `devices/<dev>/debugfs/` reads exact file names only: the engine, topology, firmware (`guc_info`,
  `huc_info`, `gsc_info`, `guc_pc`), workaround, power gate, memory manager (`vram_mm`, `ggtt`,
  `gtt_mm`, `stolen_mm`, `vram_bad_pages`) and display state (`i915_*_status`,
  `i915_display_info`, `i915_vbt`) files, looked for in the `gt*/` and `tile*/gt*/` layouts. A name
  the driver does not have is skipped silently; if none exists the source says so. The GuC log, up
  to 4 MiB per GT, is `devices/<dev>/guc-log/` in `full`, read the same way: after a hang the xe
  device coredump and the i915 error state in `dumps/<dev>/` already hold a GuC log snapshot, so the
  live log is for firmware problems without a hang (power, frequency, SLPC). Anything that can
  change state when opened, or write into the kernel log (`*force*`, `*reset*`, `*inject*`,
  `fail_*`, `*dmesg*`, `*lfd*`, `forcewake_all`, `wedged_mode`), is never read, at any level.
- `system/state.txt` records the kernel taint value with its flags spelled out (a `W` means a
  warning already fired), the `xe` and `i915` module builds and state, the suspend counters (which
  device failed an S3/S4 transition), `panic_on_warn`, `core_pattern`, whether devcoredump is
  disabled and whether a BPF CPU scheduler (`sched_ext`, common on CachyOS) is loaded, and which.
  `kernel/config.txt` keeps the symbols of the running kernel's configuration that change how a report
  reads (debug checks, devcoredump, IOMMU defaults, PCIe AER, lockdep, sanitizers), from
  `/proc/config.gz` or `/boot/config-<release>`.
- `kernel/modprobe-config.txt` shows the modprobe options and blacklists that mention `xe`, `i915`,
  `drm` or `vfio`, and the `xe` configfs tree. This is how an unprivileged run learns that
  `xe.force_probe`, `enable_psr` or `wedged_mode` were set, since most `xe` module parameters are
  readable by root only.
- `kernel/firmware.txt` starts with the firmware each module requests (`modinfo -F firmware xe` and
  `i915`) and whether the kernel's firmware loader would find it: each name is looked up, plain or
  with `.zst` or `.xz`, in `firmware_class.path`, `/lib/firmware/updates/<release>`,
  `/lib/firmware/updates`, `/lib/firmware/<release>` and `/lib/firmware`, and the names found
  nowhere are listed (at most 50 per module). The modules request the firmware of every platform
  they support, so a missing blob matters only for the GPU it belongs to; its file name starts
  with the platform (`bmg_`, `lnl_`, `adlp_`).
- `system/platform-devices.txt` lists the management engine devices with their firmware versions (the
  `gscfi` one that belongs to the GPU gives the GSC firmware version without root), the GPU's flash
  partitions, the telemetry regions with their `guid` and the perf events the driver registers
  (names only; no event is opened). `system/power.txt` records power supplies, the platform profile,
  package power limits, temperatures and the CPU governor; battery serial numbers and model names are
  not read.
- `system/security.txt` also records `module.sig_enforce` and, from the UEFI variables, whether
  Secure Boot is enabled, whether the firmware is in setup mode and whether shim validation is
  disabled: an unsigned out-of-tree driver (a DKMS backport of `i915` or `xe`) does not load under
  Secure Boot.
- `system/selinux-denials.txt` keeps the AVC denials of `/dev/dri` and `/dev/mei` access from the
  last 16 MiB of `/var/log/audit/audit.log` (the newest 200); a confined service that is denied the
  render node gets no GPU driver message at all.
- `system/igsc.txt` runs `igsc list-devices` and, for each device listed, `igsc fw version`,
  `fw-data version`, `oprom-data version` and `oprom-code version` with `--device`. Nothing is
  updated. `igsc` opens the GPU's management engine interface (`/dev/mei*`), which only root can
  open on most systems; the row is then skipped with `needs root`. An integrated GPU or an image the
  device does not have gives a non-zero exit, recorded as it is.
- `system/bmc-info.txt`, `bmc-clock.txt`, `bmc-sel.txt`, `bmc-sensors.txt` and `bmc-fru.txt` run
  `ipmitool mc info`, `sel time get`, `sel elist`, `sdr elist` and `fru print` against the
  baseboard management controller through the kernel's IPMI interface (in band; nothing is
  changed). They need root and a device node (`/dev/ipmi0`, `/dev/ipmi/0` or `/dev/ipmidev/0`,
  mode 0600 root). A host without any node (load `ipmi_si` and `ipmi_devintf`) gets `skipped`,
  "no IPMI device", whoever runs the tool; where a node exists, a normal user gets `skipped`,
  `needs root`. The commands share one guard group of their
  own, so a controller that does not answer cannot stall the other sources. The event log dates are
  the controller's local time; `bmc-clock.txt` gives its clock to compare with the host's. The
  event log is kept to its newest 1 MiB, and `--since` does not filter it. In `bmc-fru.txt` the
  values of the `Serial` and `Serial Number` lines, the `Asset Tag` and `Service Tag` lines and the
  `Board Extra`, `Chassis Extra` and `Product Extra` lines (vendor fields that often hold serial
  numbers or MAC addresses) become `<serial>`, and a GUID written as 32 hex digits, undashed or in
  space-separated groups, becomes `<uuid>`.
- `system/wsl.txt` (WSL 2 guests): whether `/dev/dxg` exists, the files in `/usr/lib/wsl/lib`, and
  for each folder of the mounted Windows driver store (`/usr/lib/wsl/drivers`) its `DriverVer` (from
  the `.inf`) and the Linux libraries, ICD and JSON files it ships. In WSL the GPU is not a PCI
  device of the guest, so these name the driver Level Zero and OpenCL load.
- `packages/dpkg.txt`, `packages/rpm.txt` and `packages/pacman.txt` keep the GPU drivers and
  runtimes and the rest of the graphics stack: Mesa, Vulkan, `libdrm`, the loaders, the kernel image, headers and firmware
  packages, display servers and compositors, `qemu` and `libvirt`; `packages/rpm.txt` adds the
  package vendor. `packages/repositories.txt` lists the apt, yum and zypper repositories and the
  repository sections of `pacman.conf` with their `Server` and `Include` lines, in pacman's search
  order (never keys), under neutral names `repo-1`, `repo-2`, ... instead of file names; a
  repository line whose URL has credentials or looks like it carries a token (a query string, a long
  token in the path) is withheld. `packages/pacman-log.txt` keeps the
  lines of `/var/log/pacman.log` that name one of those packages (installs, upgrades, removals and
  the pacman command lines that asked for them), the last 1 MiB of them. Arch names its kernel
  package `linux` (`linux-lts`, `linux-zen`, ...), which the filter cannot tell from every other
  package with `linux` in its name, so it is not kept; `system/uname.txt` names the running kernel.
- The same version string is built differently by different repositories (a distribution package,
  Intel's repository, a PPA, an x86-64-v3 rebuild), so the origin rows say where each installed
  GPU-related package came from, from the local package databases only (no network access).
  `packages/pacman-origin.txt` keeps the `pacman -Sl` lines of the installed GPU-related packages:
  pacman installs from the first repository that has a package, so the first line of a name is its
  origin, and `[installed: <version>]` marks an installed build that repository no longer carries.
  It then lists the GPU-related packages of `pacman -Qm`, which no configured repository provides
  (AUR or local builds). `packages/apt-origin.txt` runs `apt-cache policy` on the installed
  GPU-related packages and keeps the installed version with the repositories that carry it; a
  version whose only line is `/var/lib/dpkg/status` came from a local `.deb` or a repository that is
  no longer configured. `packages/dnf-origin.txt` is `dnf -C list --installed` (the cache only, no
  metadata download), whose last column is the repository each package was installed from.
- `system/gpu-runtime.txt` records `ocloc --version` (the compute runtime release), the answers of
  `ocloc query OCL_DRIVER_VERSION`, `NEO_REVISION` and `IGC_REVISION` (run in a private temporary
  directory, since ocloc writes each answer into a file of its working directory) and, for each GPU
  runtime library in the loader cache (`libigc`, `libigdfcl`, `libiga64`, `libopencl-clang`,
  `libze_intel_gpu`, its `_legacy1` build for older GPUs, `libze_intel_npu`, `libze_loader`, the
  validation and tracing layers, `libigdrcl`, `libigdgmm`, `libOpenCL`, `libsycl`, the Unified
  Runtime loader and Level Zero adapters, `libpti`, and Metrics Discovery (`libigdmd`) and the
  Metrics Library (`libigdml`)), the path the cache gives and the file it
  finally resolves to, whose name carries the library version (`libze_loader.so.1.32.0`). This is
  what a process would load, which can differ from the package list when a runtime was built from
  source or copied into `/usr/local` or `/opt`. IGC does not record its release in `libigc.so` (its
  file name has only the soname version, such as `libigc.so.2.41.0`); `IGC_REVISION` gives its
  source revision where the build recorded one (`(empty: this build did not record it)`
  otherwise), and the package lists give the release. The file ends with each OpenCL ICD file of
  `/etc/OpenCL/vendors` and the library it names resolved to its real file (a bare name through the
  loader cache, as the ICD loader would). A missing `ocloc` is noted in the file; the libraries are
  still listed.
- `system/icd.txt` lists the OpenCL, Vulkan and EGL driver and layer manifests the loaders search;
  `system/umd-config.txt` shows `/etc/drirc`, `~/.drirc`, `igdrcl.config` of the current directory
  and the state of the shader and compiler caches (names, sizes and times, not contents; the home
  directory is written as `~`). It reads the home and working directories, which can sit on a
  network file system, so it runs in a guard group of its own, and only regular files are read (a
  FIFO, or a link to some other file, is reported as not a regular file).
- `tools/oneapi-logs.txt` lists the regular files of `~/.oneapi_logs` (the loader's log directory) by
  name, size and UTC modification time, up to 200 names. Contents are not copied; attach the files
  you want to share with `--attach`. It is in the same guard group as `system/umd-config.txt`, needs
  no root and is not gated: a normal user gets the listing of their own home directory (and under
  `sudo`, whatever `HOME` the shell passed on).
- `tools/clinfo-limits.txt` records, per OpenCL platform and device, `CL_PLATFORM_NAME`,
  `CL_DEVICE_NAME`, `CL_DEVICE_MAX_MEM_ALLOC_SIZE` (the largest single buffer the runtime allows,
  often the first suspect when a large allocation fails) and `CL_DEVICE_GLOBAL_MEM_SIZE`, from
  `clinfo --raw --prop ...`. An older `clinfo` without `--prop` ignores the option and prints the whole
  raw listing; only those lines are kept. The full dump is `tools/clinfo.txt` (`--full`).
- `tools/vpl-inspect.txt` is `vpl-inspect -b`: each VPL implementation the dispatcher finds (on
  Linux the GPU runtime `libmfx-gen.so`), its library path, acceleration mode (VA-API, D3D11), API
  version and device id. The decoder, encoder and VPP capabilities of `vpl-inspect` without options
  run to some 100 KiB and are in `tools/vpl-inspect-caps.txt` (`--full`).
- `tools/vulkaninfo.txt`, `tools/eglinfo.txt`, `tools/clinfo-list.txt`, `tools/vainfo.txt` and the
  other tool rows confirm which user-mode driver was actually loaded. They open the render node and
  load the driver, so they run in a guard group of their own. A tool that runs into its time limit
  skips the tools after it in that group, which most likely wait on the same stuck state; the
  host sources are not affected. A tool that crashes (a Vulkan loader with two incompatible drivers
  does) is recorded as `failed` with the signal; that is itself a finding.
- `tools/level-zero.txt` is what Level Zero itself reports, for systems without `xpu-smi`. It
  submits no work and changes nothing: it loads `libze_loader.so.1` in a child process (killed after
  15 seconds, in a guard group of its own) and records the file the loader was loaded from (`file:`
  under `[loader]`), then per driver the API version and the driver
  version (`driverVersion`, and its compute runtime reading as `major.minor.build`, where the build
  is the last field of the release); per device, the name, ids, flags (integrated, sub-device, ECC,
  on-demand paging), core clock, `maxMemAllocSize`, EU topology, the IP version (architecture,
  release, revision, which tell steppings apart), the PCI address and fastest link (to match
  `--device`), the sub-device count, each memory and each engine group (compute, copy) with its
  queue count. From Sysman (`zesInit`), per device: whether a reset is required and why, the
  repair status, the PCI link state, firmware names and versions, each frequency domain with its
  actual and requested frequency and throttle reasons, each memory module with its health and free
  memory, and each temperature sensor. A query the driver or loader does not support is recorded
  with its result code (`not exported by this loader` for an entry point an older loader lacks)
  and the next one runs. Device and driver UUIDs are not recorded. The child runs with the loader's
  logging on (`ZEL_ENABLE_LOADER_LOGGING=1`, `ZEL_LOADER_LOGGING_LEVEL=debug`,
  `ZEL_LOADER_LOG_CONSOLE=1`, so nothing is written to `~/.oneapi_logs`, and
  `ZE_ENABLE_LOADER_DEBUG_TRACE=1`); those lines, which say which driver libraries the loader found,
  loaded or rejected and why, are kept under `[loader log]`.
- `tools/level-zero-metrics.txt` checks GPU metrics the way a profiler uses them. A child process
  (killed after 20 seconds, in the guard group of the enumeration) starts with
  `ZET_ENABLE_METRICS=1` and lists each device's metric groups (name, sampling type, domain and
  metric count). It then activates one time-based group (`ComputeBasic` where there is one), opens
  a metric streamer on it and reads what it collected in 200 ms, then activates one event-based
  group and creates a query pool and a query from it. Each group is deactivated afterwards and no
  work is submitted. The file starts with the observation settings (`observation_paranoid`,
  `perf_stream_paranoid`) and whether the collection ran as root, then one `result:` line per device
  with the first call that failed. With the setting at 1, opening a streamer needs root,
  CAP_PERFMON or CAP_SYS_ADMIN; without them the runtime reports errors that do not say so (on a
  B70, an unknown error from the streamer and an invalid argument from the query pool), and a
  `hint:` line points at the setting. Without Metrics Discovery
  `zeInit` itself fails with `ZE_RESULT_ERROR_DEPENDENCY_UNAVAILABLE` in a process that sets
  `ZET_ENABLE_METRICS=1`, and a `hint:` line says that too. The runtime's metrics log
  (`NEOReadDebugKeys=1`, `PrintL0MetricLogs=7`, debug level) is kept under `[runtime log]`.
- `tools/level-zero-build.txt` checks that the graphics compiler works, which the version lists
  cannot show. A child process (killed after 30 seconds, in the guard group of the enumeration)
  builds a small SPIR-V kernel (`src/sources/probe_kernel.cl`) for each device with
  `zeModuleCreate` and creates the kernel from the module; nothing runs on the device. It runs
  with the compute runtime's compiler cache off (`NEO_CACHE_PERSISTENT=0`), since a cached module
  is loaded without running the compiler. One `result:` line per device gives the build time and
  the size of the native binary, or the first call that failed with the first line of the build
  log; the whole build log follows under the device.
- `tools/opencl-build.txt` builds the same kernel from its OpenCL C source on every GPU device of
  every OpenCL platform (`clCreateProgramWithSource`, `clBuildProgram`, `clCreateKernel`), which
  also runs the compute runtime's OpenCL C front end (`libigdfcl`, opencl-clang). It runs the same
  way: a child killed after 30 seconds, the compiler caches off (`NEO_CACHE_PERSISTENT=0`, and
  `MESA_SHADER_CACHE_DISABLE=true` for rusticl), one `result:` line per device named
  by its PCI address (`cl_khr_pci_bus_info`) and platform, then each device's build log.
- `tools/sycl-ls-trace.txt` runs `sycl-ls` again with `SYCL_UR_TRACE=1`, which makes the DPC++
  runtime log how Unified Runtime discovers its adapters and devices (it sets `UR_LOG_LOADER` and
  the adapter loggers to `level:info;output:stdout`). When `tools/sycl-ls.txt` lacks a device, this
  file says which adapter library was or was not loaded and what the adapter reported.
- `system/drm-clients.txt` lists the processes that hold a DRM device node open and the `drm-*`
  usage lines of each (memory per region, engine time). Without root only the caller's own processes
  can be listed, and the source is then `truncated` with `needs root`. Every read goes through the
  guarded reader, and the scan stops after 5 seconds. `xpu-smi/<dev>/ps.json` is the unprivileged
  view of the same question.
- `system/display-session.txt` lists the login sessions from `loginctl show-session` (type
  `x11`, `wayland` or `tty`, desktop, seat, state; not the user name or remote host), because under
  sudo the caller's `XDG_SESSION_TYPE` and `WAYLAND_DISPLAY` are gone. With root it also reads the
  `clients` file of each GPU's debugfs directory and names the process that holds DRM master, the
  display server; `systemd-logind` usually shows as master as well, because it opens the card for
  the session.
- `system/gpu-activity.txt` reads each GT twice, 2 seconds apart: the actual and requested
  frequency, the idle residency (`rc6_residency_ms` on i915, `gtidle/idle_residency_ms` on xe) and
  the throttle status and reasons. A GT idle for at least 80% of the interval is reported as idle,
  otherwise as busy, or busy and throttled with the reasons set (`pl1`, `thermal`, ...). Between
  the two readings the DRM client scan runs twice, and each client's engine use is the change in
  its `drm-engine-*` time (divided by the class's engine count) or in its `drm-cycles-*` against
  `drm-total-cycles-*`; the busiest client is named at the top. A GT that is not idle while no
  client used an engine is reported as held awake, with its idle state (`gtidle/idle_status` on xe)
  and, as root, the forcewake references the driver holds on it (the `force wake` lines of the xe
  debugfs `info`): a reference that is never released keeps the GT out of its idle state and the
  card drawing power with nothing running. A runtime-suspended device is
  reported as idle and not read, so the sample does not wake it. Without root only the caller's
  own processes are scanned, and the source is then `truncated` with `needs root`.
- `processes/<pid>/` exists only for the processes named with `--pid`, whatever the profile. The
  libraries listed are the compute runtime set of `system/gpu-runtime.txt` plus `libigdrcl`,
  `libmesa*` and `libvulkan_intel*`; a path ending in ` (deleted)` is a library that was replaced on
  disk after the process loaded it, so the process runs an older runtime than the one installed. A
  thread in state `D` with a wait channel such as `dma_fence_default_wait` is waiting on the GPU.
  The process's memory map lock can be held by a thread stuck in the driver, so `/proc/<pid>/maps`
  and `environ` are read last, through a guard group of the process's own.
- `dumps/<dev>/nvm*` (`nvm-<partition>.bin` and `nvm.txt`) exist only with `--nvm`, whatever the
  profile, and run after every source that only reads, before `devices/probe.txt`; see `--nvm` in
  [Usage](#usage).
- `devices/probe.txt` exists only with `--probe`, whatever the profile, and runs after every source
  that only reads, the xpu-smi views and the attachments included; the archive is flushed to disk
  before it runs. It names each Level Zero device (name, PCI device id, `maxMemAllocSize`), the
  result and time of every call (`zeContextCreate`, `zeMemAllocDevice`,
  `zeCommandListCreateImmediate` on queue group 0, `zeCommandListAppendMemoryFill`,
  `zeCommandListHostSynchronize` with a 5 s timeout, `zeDeviceGetStatus`), then the copy engine
  found (`copy engine: queue group <n>`, or `none` when no group copies without computing) and the
  same three fill calls on it, marked `(copy)`, and a verdict; the first `result:` line sums them
  up. The copy engine is not tried when the compute fill did not complete or the device status
  was not `ZE_RESULT_SUCCESS`. When every fill completed, the child ends through the normal exit,
  so the compute runtime stops the batches it keeps on each engine; ended without its exit
  handlers, those batches fault when the kernel removes the address space. When a fill is still
  pending, the child skips the exit handlers, which could wait for the GPU.
- `system/mtrr` and `system/pci-devices` are plain copies of the `/proc` files. `system/pci-devices`
  needs no root. The kernel opens `/proc/mtrr` only with `sys_admin`, although the file is
  world-readable, so a normal user gets `skipped` (`needs root or CAP_SYS_ADMIN`). A kernel that
  uses PAT without MTRR does not provide `/proc/mtrr`; the row is then skipped as `not present`.
- `system/iomem` needs `sys_admin`: without it the kernel prints every address as zero, so the
  file would say nothing. `system/cpuinfo` prints one block per kind of CPU with the processors
  that share it, not one per logical CPU. `system/env.txt` records where the diagnostic tools
  resolve instead of copying `PATH`. It keeps a variable only when its prefix is one of the GPU
  runtime ones and its name is not that of a credential, account, licence or network location; a
  path-valued variable (`*_DIR`, `*_PATH`, `*_FILES`, `*ROOT`, `LD_LIBRARY_PATH`) is shown only when
  every entry is in a system directory, else as `<path>`. The prefixes include OpenMP offload
  (`LIBOMPTARGET_`, and `OMP_TARGET_OFFLOAD`), oneCCL and MPI (`CCL_`, `I_MPI_`, and `FI_PROVIDER`),
  oneDNN (`ONEDNN_`, `DNNL_`) and the profiling interface (`PTI_`); `SETVARS_COMPLETED`, `CMPLR_ROOT`,
  `MKLROOT` and `TBBROOT` show whether and from where the oneAPI environment was sourced.
  `DISPLAY` and `WAYLAND_DISPLAY` are written as `(set)` only, since a value can name a machine.
  With `NEOReadDebugKeys` set, the variables named in the compute runtime's list of debug keys are
  recorded too, and no others.
- `tools/coredumpctl.txt` lists recent user-space crashes (newest first) with the program name only,
  not the executable's directory; `coredumpctl` runs with `TZ=UTC`, so the times are in UTC. `system/container.txt` lists only the mounts that matter to a GPU
  stack (device nodes, firmware, loader directories, sysfs, devtmpfs, cgroup, overlay) as mount
  point, type and source; the directory a bind mount comes from is not written. The `core_pattern`
  in `system/state.txt` is shown only when it points into a system directory.
- `tools/gpu-trace.txt` and `tools/gpu-trace.dat` exist only with `--trace`, whatever the
  profile, and `tools/unitrace-version.txt` only where `unitrace` is installed (see
  [Application traces](#application-traces-unitrace)).
- `tools/active-traces.txt` lists the trace buffers the kernel already has, the top-level one and each
  `instances/*` of tracefs (`/sys/kernel/tracing`, else `/sys/kernel/debug/tracing`), with their
  `tracing_on`, `current_tracer`, `buffer_size_kb` and the number of enabled events in `set_event`.
  A buffer records GPU events when `set_event` has an `xe:`, `i915:`, `drm:`, `gpu_scheduler:` or
  `dma_fence:` event, or when its tracer is not `nop`; the tail of its `trace` file is copied as
  `tools/active-trace-top.txt` or `tools/active-trace-instances-<name>.txt`: the newest events within
  the cap (1 MiB, 64 MiB with `--full`), taken from a full render of the buffer, so a trace someone
  started before the hang is not lost. At most 64 instances are examined; the summary counts the
  rest. Nothing is written to tracefs, and `trace_pipe` is never opened because reading it consumes
  the events. Opening `trace` pauses that instance's recording until the file is closed only when its
  `options/pause-on-trace` is set; it is off by default, but the latency tracers (`irqsoff`,
  `preemptoff`, `preemptirqsoff`) set it, so such a buffer pauses while it is copied. With `--trace`
  the top-level buffer is skipped: `trace-cmd reset` normally leaves it idle, and if the reset failed
  its events are already in `tools/gpu-trace.dat`. Needs root.
- `tools/coredump-<n>.txt` (`--full`, where `coredumpctl` is installed): of the 3 newest crashes in
  the `coredumpctl list` window (`--since` applies), the crash reports (`coredumpctl info`) whose
  stack trace has a frame in `libze_intel_gpu`, `libze_loader`, `libigc`, `libigdrcl`, `libOpenCL`
  or `libigdfcl`. The stack traces are the ones systemd-coredump stored in the journal when the
  process crashed; no core file is read. The command line is replaced by `(omitted)` and absolute
  paths are cut to their last component, as in `tools/coredumpctl.txt`. When none of those crashes
  is in the GPU runtime the source is `skipped` with that reason.
- `system/memory-limits.txt` (`--full`) records memory pressure, transparent huge pages, the
  mapping limit and the locked memory limit, which matter for unified shared memory and allocation
  failures.
- `system/numa.txt` and `system/iommu.txt` need no privilege: they read world-readable sysfs and
  proc files, so a normal user gets the full files. The NUMA file lists each node (CPUs, distances,
  free memory, huge pages by size), the system-wide huge page counters, transparent huge pages and
  the NUMA node and local CPUs of each selected GPU. The IOMMU file lists each unit and its driver,
  the IOMMU words of the kernel command line, the groups by type and points to each GPU's
  `devices/<dev>/iommu.txt`. At most 64 nodes, 8 huge page sizes and 4096 groups are listed.
- Child processes run with core dumps disabled, so a crashing tool never leaves a core file in the
  current directory.

### Windows

| Profile | Needs | Path | Why |
|---|---|---|---|
| minimal | - | `xpu-smi/version.txt` | build provenance and the Level Zero loader in use |
| minimal | - | `system/os.txt` | operating system name, version, build and boot time |
| default | - | `system/systeminfo.txt` | systeminfo: hardware, firmware and hotfix summary |
| minimal | - | `system/clocks.txt` | UTC time, the local offset from UTC and the last boot time |
| minimal | - | `system/env.txt` | environment variables that change GPU runtime behaviour |
| minimal | - | `system/id.txt` | invoking user, groups and privileges |
| minimal | - | `system/wmi-video.txt` | display adapters as the WMI video controller class |
| minimal | - | `system/wmi-display-drivers.txt` | installed display driver packages and their signatures |
| default | - | `system/monitors.txt` | connected monitors: make, model, year and connector type, without serial numbers |
| default | - | `system/power-sleep-states.txt` | available sleep states and why others are unavailable |
| default | - | `system/power-scheme.txt` | the active power scheme |
| default | - | `system/power-pcie.txt` | PCI Express link state power management settings |
| default | elevated | `system/power-requests.txt` | what is keeping the display or system awake |
| default | - | `system/gpu-counters.txt` | one sample of GPU engine utilisation and memory use per process |
| default | - | `system/isolation.txt` | virtualization-based security, code integrity and hypervisor state |
| default | - | `system/wsl.txt` | WSL version, the Direct3D and DXCore libraries it maps into guests, and each distribution's state |
| default | elevated | `system/bcdedit.txt` | boot settings such as test signing and debug mode |
| minimal | - | `devices/pnputil-devices.txt` | display devices, their problem status and driver candidates |
| default | - | `devices/pnputil-drivers.txt` | display drivers in the driver store |
| full | - | `devices/display-class-registry.txt` | display device class registry key |
| default | - | `devices/directx-registry.txt` | DirectX adapters as DXGI sees them: driver version, memory, ids |
| default | - | `devices/gpu-preference-registry.txt` | per-application GPU choice on systems with more than one GPU |
| default | - | `devices/intel-igfx-registry-machine.txt` | compute-runtime debug keys set in the registry (read before the environment) |
| default | - | `devices/intel-igfx-registry-user.txt` | compute-runtime debug keys set in the registry (read before the environment) |
| default | - | `devices/khronos-icd.txt` | OpenCL and Vulkan drivers and layers the loaders find, with library versions |
| default | - | `devices/pcie-link.txt` | PCIe link speed and width, dedicated memory and BAR ranges: whether Resizable BAR is active |
| minimal | - | `kernel/graphicsdrivers-registry.txt` | graphics kernel settings (TDR, scheduler) |
| minimal | - | `kernel/crashcontrol-registry.txt` | whether a crash or watchdog dump can be written at all |
| default | - | `kernel/localdumps-registry.txt` | where and how user-mode crash dumps are written |
| default | - | `kernel/dwm-registry.txt` | window manager settings such as the multiplane overlay override (OverlayTestMode) |
| minimal | - | `kernel/system-events.txt` | display, power and hardware-error events from the System log |
| default | - | `kernel/application-events.txt` | application crash and error-reporting events |
| default | - | `kernel/graphics-channel-events.txt` | events of the DxgKrnl, window manager, live dump and Intel graphics channels found on this machine |
| default | - | `kernel/etw-providers.txt` | registered tracing providers of Intel graphics, DxgKrnl and display components |
| full | - | `kernel/` (`System.evtx`) | the System event log as a binary .evtx export |
| default | - | `kernel/setupapi.dev.log` | device and driver installation log |
| default | elevated | `dumps/listings.txt` | crash dump and GPU hang report files, listed but not copied |
| default | elevated | `dumps/wer-kernel-reports.txt` | GPU hang and live kernel event report parameters (code, module, driver), without dumps |
| default | - | `dumps/user-crashdumps.txt` | the invoking user's crash dump files, listed but not copied |
| default | - | `packages/driverquery.csv` | all loaded drivers with versions and dates |
| default | - | `packages/umd-versions.txt` | versions of the user-mode graphics, compute and media driver libraries |
| default | - | `packages/intel-software.txt` | installed Intel graphics software and its version |
| default | - | `packages/intel-logs.txt` | Intel driver and software installer logs, listed but not copied |
| default | - | `tools/level-zero.txt` | Level Zero drivers, devices, IP versions and Sysman state; the loader's driver search log |
| default | - | `tools/level-zero-metrics.txt` | Level Zero metric groups, and whether a metric streamer and a query pool open; the runtime's metrics log |
| default | - | `tools/opencl-build.txt` | Whether each GPU's OpenCL driver builds a small kernel from source: build log, time and binary size |
| default | - | `tools/level-zero-build.txt` | Whether the graphics compiler builds a small kernel for each device: build log, time and native binary size |
| default | - | `tools/opencl.txt` | OpenCL platforms and devices as the ICD loader reports them, where clinfo does not exist |
| default | - | `tools/vulkaninfo.txt` | Vulkan loader, drivers and devices |
| default | - | `tools/sycl-ls.txt` | SYCL platforms and devices |
| default | - | `tools/sycl-ls-trace.txt` | sycl-ls with SYCL_UR_TRACE=1: how Unified Runtime discovered its adapters and devices, and why one is missing |
| default | - | `tools/ocloc-version.txt` | compute runtime release of the offline compiler |
| default | - | `tools/unitrace-version.txt` | version of the Level Zero, OpenCL and SYCL application tracer |
| default | - | `tools/vpl-inspect.txt` | VPL implementations the dispatcher finds: library, acceleration mode, API version, device |
| full | - | `tools/vpl-inspect-caps.txt` | decoder, encoder and VPP capabilities of each VPL implementation |
| minimal | elevated | `tools/gpu-trace.txt` | the WPR calls of --trace, their output and how long the recording ran |
| minimal | elevated | `tools/gpu-trace.etl` | WPR GPU and light Video trace of --trace, for GPUView or Windows Performance Analyzer |
| full | - | `tools/dxdiag/` | DirectX diagnostic report |
| minimal | - | `xpu-smi/discovery.json` | xpu-smi device discovery |
| default | - | `xpu-smi/topology.txt` | xpu-smi topology matrix |
| default | - | `xpu-smi/<dev>/discovery.json` | xpu-smi discovery of one device |
| default | - | `xpu-smi/<dev>/stats.json` | xpu-smi statistics of one device |
| default | - | `xpu-smi/<dev>/config.txt` | xpu-smi configuration of one device |
| default | - | `xpu-smi/<dev>/ras-counters.csv` | xpu-smi RAS error counters of one device |
| default | - | `xpu-smi/<dev>/samples.csv` | xpu-smi metric samples, one second apart |
| minimal | - | `attachments/<n>-<name>/` | A file or directory given with --attach; text is redacted, binary files are not. |

Notes on the Windows table:

- Event queries use the `--since` window (72 hours by default).
- `tools/gpu-trace.txt` and `tools/gpu-trace.etl` exist only with `--trace`, whatever the profile.
- `kernel/System.evtx` is an identifying binary source: it is collected only with `--full` and
  `--no-redact`.
- Output of `systeminfo`, `pnputil` and `wevtutil`, which print in the OEM code page when piped, is
  converted to UTF-8.
- `system/env.txt` records `PATH` (it decides which `OpenCL.dll` or `vulkan-1.dll` loads first) and
  the Level Zero, Mesa, Vulkan, OpenGL, OpenCL and media variables. While `NEOReadDebugKeys` is set
  to something other than `0`, compute-runtime debug keys are recorded too, but only names on the
  runtime's own debug-key list (bare or with a `NEO_OCL_`, `NEO_L0_` or `NEO_` prefix); values are
  cut at 512 characters and nothing else in the environment is recorded. The file ends with where
  `xpu-smi`, `vulkaninfo`, `sycl-ls`, `ocloc`, `unitrace`, `vpl-inspect` and `wpr` were found (the configuration
  file, then PATH), one `# <tool>: <path>` line each.
- `system/isolation.txt`: `Win32_DeviceGuard` answers only in an elevated prompt; the file says so
  when it is empty.
- `system/wsl.txt` runs `wsl --version`, `wsl --status` and `wsl --list --verbose`, none of which
  starts a distribution, with `WSL_UTF8=1` (older builds ignore it and print UTF-16, which is
  converted). The top names the WSL version with its Direct3D and DXCore libraries, the ones mapped
  into guests for `/dev/dxg`, and each distribution with its state and WSL version (WSL 1 has no GPU
  path). It is skipped where `wsl.exe` is missing.
- `system/gpu-counters.txt` reads the counters by their English paths. `Get-Counter` takes paths in
  the display language, so on a localised Windows that finds nothing; the file then says so and
  reads the same counters from the WMI performance classes
  (`Win32_PerfFormattedData_GPUPerformanceCounters_GPUEngine`, `..._GPUAdapterMemory`,
  `..._GPUProcessMemory`), whose names do not depend on the language, twice a second apart.
- `devices/khronos-icd.txt` also lists, for each present display adapter, the
  `OpenCLDriverName`, `VulkanDriverName` and `LevelZeroDriverPath` values (and their `Wow` forms)
  of its class key, with the file version or manifest of each. Current drivers register there and
  not under the Khronos keys, which are then all `not present`.
- `devices/pcie-link.txt` describes every present Intel PCI display adapter: the current and
  maximum link speed (`2.5` to `64 GT/s`) and width from the PnP device properties, the dedicated
  memory the driver reports (`HardwareInformation.qwMemorySize`) and the memory ranges Windows
  assigned to the device (from the kernel resource map, `HKLM\HARDWARE\RESOURCEMAP`; WMI leaves
  out large ranges), largest first. A range at least as large as the dedicated memory means
  Resizable BAR is active; a dedicated GPU whose largest range is 256 MiB has it off (or
  above-4G decoding is off in the firmware). The comparison does not apply to an integrated GPU
  (bus 0). A link below its maximum can be power saving at idle; compare under load. A discrete
  Arc GPU sits behind a PCIe switch on its card: Windows reports only the link from that switch to
  the GPU (2.5 GT/s x1), not the slot link, and the file says so in a `link note` line.
- `tools/vulkaninfo.txt`, `tools/sycl-ls.txt`, `tools/sycl-ls-trace.txt`,
  `tools/ocloc-version.txt`, `tools/unitrace-version.txt` and `tools/vpl-inspect*.txt` exist only
  where the tool is found (PATH or the configuration file).
  They load the user-mode driver, so they run in a guard group of their own with a 20 s limit.
  `tools/ocloc-version.txt` has the same `ocloc --version` and `ocloc query` report as the top of
  `system/gpu-runtime.txt` on Linux (50 s limit); the ocloc of oneAPI 2025.1 rejects `--version`,
  so there the queries carry the release.
- `kernel/graphics-channel-events.txt` reads the enabled channels whose name mentions DxgKrnl, the
  window manager, live dumps, the display or the Intel graphics driver (`Intel-GFX-Info/*`),
  as found on the machine. A channel without events in the `--since` window is listed with
  `(no events in the window)`.
- `packages/intel-logs.txt` lists `%ProgramData%\Intel\Logs` (names, sizes and times), where the
  Intel driver and software installers write their logs; the logs themselves are not copied. Attach
  one with `--attach` when an install fails.
- `system/gpu-counters.txt` names the processes using the GPU, `dumps/user-crashdumps.txt` lists
  executable names and `packages/intel-software.txt` installed Intel products; user paths and host
  names in them are redacted.
- `dumps/wer-kernel-reports.txt` keeps the report parameters (event type, bugcheck and live kernel
  event codes, module and driver) of the newest kernel reports and drops user-interface text, loaded
  module lists, application paths and the machine name; dumps are never copied.
- `tools/level-zero.txt`, `tools/level-zero-metrics.txt` and `tools/level-zero-build.txt` are the
  Linux views of the same names (see the Linux notes), in a guard group of their own. The loader
  is `ze_loader.dll`, which the graphics driver installs in System32; it is loaded from the
  application directory and System32 only, never from the current directory or PATH. The `file:` line under `[loader]` says which file
  was loaded. The metrics check has no observation setting to report; its `access:` line says
  whether the collection ran elevated.
- `tools/opencl-build.txt` is the Linux view of the same name, in the guard group of the Level Zero
  views; it loads `OpenCL.dll` like `tools/opencl.txt`.
- `tools/opencl.txt` stands in for `clinfo`, which Windows does not have. A child process (killed
  after 15 seconds, in the guard group of the user-mode tools) loads `OpenCL.dll`, the ICD loader
  the graphics driver installs in System32, the same way as the Level Zero loader, and lists each
  platform (name, vendor, version, profile) and each device (name, type, vendor id, device, driver
  and OpenCL C versions, compute units, clock, global memory and largest allocation). A query that
  fails is written with its `CL_*` code and the next one runs; nothing is created on a device.
- The `health`, `raslog`, `crashlog` and `amc-*` views, the coredumps, firmware crash logs, `drm-ras`
  counters and the `--probe` fill exist on Linux only. GPUs are found with one PowerShell query of
  the PnP devices.

## Access required

An ordinary user, with no group membership and no `sudo`, still collects most of the bundle: the
operating system, kernel version, taint flags and command line, the kernel build configuration, the
readable sysfs attributes of the GPU, the PCIe link chain and BAR layout, the GSC firmware version,
the display connectors, the PCI listings, the package list and repositories, the kernel log where the
system allows it, and, where the user may open a render node, the user-mode tools and the `xpu-smi`
queries.

Every source is attempted. A source that is denied is not an error: the archive is still written,
the source is recorded in the manifest as `skipped` (or `truncated` when part of it was readable)
with the access it needs, and the report on stdout counts it under the access it needs. The `NEEDS` column
and the manifest `gate` entry use these five names:

| Gate | Needs (exact text) | Covers |
|---|---|---|
| `kernel_log` | root, CAP_SYSLOG, membership of the 'adm' or 'systemd-journal' group, or sysctl kernel.dmesg_restrict=0 | `kernel/kmsg.txt`, `kernel/kmsg-prev-boot.txt`, `kernel/gpu-history.txt`, `system/syslog` |
| `device_access` | membership of the 'render' group, or root | the `xpu-smi` queries, `clinfo`, `vainfo`, `vpl-inspect`, `vulkaninfo`, `eglinfo`, `sycl-ls`, `intel_gpu_top`, the Level Zero enumeration (`tools/level-zero.txt`), the Level Zero metrics check (`tools/level-zero-metrics.txt`), the compile checks (`tools/level-zero-build.txt`, `tools/opencl-build.txt`), the `--probe` fill |
| `root` | root | debugfs, the `--nvm` flash copy, coredumps, the i915 error state, firmware crash logs, the `igsc` firmware versions, the SELinux audit log, the `--trace` recording, `drm-ras` counters, owner-only sysfs attributes, most `xe` module parameters, the `drm.debug` mask, DMI serial numbers, `iclg` crash logs, the management controller files (`xpu-smi/<dev>/amc-*/`), the `ipmitool` baseboard management controller rows, the detailed `xpu-smi discovery` (DMI tables), other users' DRM clients, and the descriptors, environment, libraries and wait channels of another user's `--pid` process (the process's own user can read them too) |
| `sys_admin` | root or CAP_SYS_ADMIN | PCI configuration space beyond the first 64 bytes: `lspci -vvv` link and AER detail, `lspci -xxxx`; `/proc/iomem` addresses |
| `elevated` | an elevated (Administrator) prompt | Windows: `dumps/listings.txt`, `dumps/wer-kernel-reports.txt`, `system/power-requests.txt`, `system/bcdedit.txt`, the `--trace` recording |

The report prints one line per missing access with the text above (`needs root: 4 not collected,
2 partial`) and ends with `Re-run with sudo for the full bundle.` (`Re-run from an elevated prompt for
the full bundle.` for `elevated`). Root also satisfies `kernel_log` and `device_access`; nothing more
is ever requested, so a first run as a normal user is safe.

When the process already has root or CAP_SYS_ADMIN and a source is still denied, the cause is outside
the tool (kernel lockdown, a container, SELinux or AppArmor). The report then prints `denied even
with root privileges (kernel lockdown, container or security policy): N not collected, M partial`
with no hint, and the manifest keeps each `gate` and `reason`.

## Privacy

Redaction is on by default. Before anything is written, every text source and every string value of
a JSON source has these replaced:

| Token | Replaces | Manifest rule |
|---|---|---|
| `<serial>`, `<uuid>` | serial numbers, asset and service tags, the `Extra` fields of FRU listings, UUIDs and GUIDs | `serials` |
| `<host>` | the names of this machine, short and fully qualified | `hostname` |
| `<user>` | the invoking and login user names, including home directory components | `users` |
| `<ipv4>`, `<ipv6>`, `<mac>` | IP and MAC addresses | `addresses` |

Collected by default: PCI addresses and device ids, driver, firmware and package versions, the
kernel and event logs, device attributes and the `xpu-smi` output, all redacted as above.

Never collected, with or without `--no-redact`:

- the PCIe Device Serial Number, blanked as `xx` in `pci/<dev>/lspci-xxxx.txt`;
- monitor serial numbers (the EDID in `devices/<dev>/display.txt` is decoded without it;
  `system/monitors.txt` on Windows leaves it out);
- battery serial numbers and model names;
- repository keys, and repository URLs that carry credentials or look like they carry a token;
- environment variables outside an allowlist of GPU runtime and locale variables (plus `PATH` on
  Windows); on Linux, a name that looks like a credential is dropped even then. The same allowlist
  applies to the environment of a `--pid` process;
- the command line and working directory of a `--pid` process: only its command name (`comm`) is recorded, and nothing is run inside its container;
- Windows crash dumps: they are listed, not copied;
- the user-interface text, module lists, application paths and machine name of WER reports.

Opt-in:

- `system/dmi-serials/` (Linux platform serial numbers): only with `--no-redact`, as root.
- `kernel/System.evtx` (the raw Windows System log): only with `--full` and `--no-redact`.
- `system/syslog` (the host system log, redacted like any text): only with `--full`.
- `tools/coredump-<n>.txt` (crash reports of GPU runtime crashes): only with `--full`. They name the
  crashed program, its systemd unit and control group, and the functions and libraries of its stack
  frames; library and executable directories are cut to the file name, the command line is omitted
  and the text is redacted like any other, but a function or unit name can still say what the
  program was. Review before sharing.

`--no-redact` turns all replacement off; the manifest `redaction` array is then empty.

Collected as written; review before sharing:

- binary files given with `--attach` (anything that is not UTF-8 text without NUL bytes, such as a
  SPIR-V module or a compiled kernel): stored as they are, never redacted. File and directory names
  under `attachments/` are kept (characters outside `[A-Za-z0-9._-]` become `_`) and not redacted;
- the management controller files (`xpu-smi/<dev>/amc-*/*.bin`): binary, as the controller wrote
  them;
- the `--trace` recording (`tools/gpu-trace.dat` or `tools/gpu-trace.etl`): system-wide kernel and
  GPU events of the recording window, including the names and ids of every process that ran, as
  the recorder wrote them;
- the flash image of `--nvm` (`dumps/<dev>/nvm-*.bin`): the firmware partitions as the flash holds
  them, stored as they are and never redacted;
- device coredumps (`dumps/<dev>/devcoredump-N.txt`): GPU engine and VM state, command stream
  snapshots, context images and the name and pid of the faulting process, as the driver wrote them
  (up to 32 MiB);
- repository URLs in `packages/repositories.txt`: a private host name in one is not recognised;
- any identifier a pattern misses, such as a host name inside a longer word. The manifest `identity`
  key is `partial` when the lookup of this machine's names timed out; a fully qualified name may
  then remain.

Matching rules:

- Host and user names match as whole words, case-insensitively, longest first, also after `/home/`,
  `/Users/`, `\Users\` and in `USER=`, `USERNAME=` and `LOGNAME=` values. They come from the kernel,
  the account files and `/etc/resolv.conf`; no DNS query is made. The domains of those names are
  replaced too, except public suffixes and well-known public services, so package repositories stay
  readable; the machine id is replaced like a host name. Percent-encoded separators (`%2F`) count as
  word boundaries.
- Common account names (`root`, `nobody`, `daemon`, `system`, `administrator`, `localhost`, ...) are
  never replaced, so `root=LABEL=...` and `Root Port` stay intact.
- Serials: values of `serial`, `serial number`, `serial_number`, `serialnumber` and `uuid` keys, and
  any 8-4-4-4-12 UUID.
- Addresses: MAC, IPv4 and IPv6. Loopback, `0.0.0.0`, PCI addresses, times and version numbers are
  left alone. A four-part version with every part below 256 reads as an IPv4 address, so it is kept
  only right after the word `version` (`WSL version: 2.6.1.0`).
- JSON: values under keys ending in `serial`, `serialnumber` or `uuid`, or named `hostname` or
  `host_name`, become the token; other strings get text redaction; keys never change.

## Bundle layout

The archive has the same layout on Linux and Windows. `timeline.txt`, `results.txt` and
`manifest.json` are the last entries. Entry names
are UTF-8 with `/` separators, never absolute, with no `.` or `..` segment. Each entry's modification
time is the time collection started. Entries are deflated when that is smaller (`compression` in
the manifest is `deflate` if any entry was, else `stored`); `unzip -t` accepts every archive.

```text
xe-bug-report-20261110T163000Z.zip
  timeline.txt the GPU events of the bundle in time order, in UTC
  results.txt  the result lines of every check file, in bundle order
  manifest.json
  xpu-smi/   version.txt  discovery.json  topology.txt  raslog/
             <dev>/       discovery.json  stats.json  config.txt  health.json
                          ras-counters.csv  samples.csv  crashlog/  amc-*/
  system/    operating system, hardware and process environment
  kernel/    kernel log, driver modules and parameters, event logs
  devices/   <dev>/ power state, sysfs attributes, BARs, IOMMU, display, debugfs, drm-ras counters (Linux);
             probe.txt, the --probe result (Linux);
             driver and device listings (Windows)
  pci/       lspci output per GPU and upstream bridge (Linux)
  processes/ <pid>/ status, DRM nodes, container context, GPU environment and GPU libraries of each --pid process (Linux)
  dumps/     <dev>/ device coredumps, raw firmware crash logs and, with --nvm, flash partitions (Linux);
             crash dump listings (Windows)
  packages/  installed GPU stack packages, or the driver list (Windows)
  tools/     clinfo, vainfo, vulkaninfo, eglinfo, the Level Zero enumeration and the other user-mode
             tools (Linux); vulkaninfo, sycl-ls and ocloc where installed, dxdiag (--full only)
             (Windows); the --trace recording
  attachments/ <n>-<name>/ the files given with --attach
```

## Timeline

`timeline.txt` lists the GPU events the bundle holds, oldest first, in UTC, each with the time
before (`-7h44m`) or after the collection started and the entry and line it came from. It is built
from the archived entries after redaction and reads nothing from the host. It holds:

- Linux: boots, suspends and resumes, driver initialisation, GPU firmware lines, and the GPU
  errors, warnings, resets and hangs of the kernel logs (the lines the extract keeps), the last line
  of the previous boot, device coredumps (`Snapshot time:`) and i915 error states (`Time:`), and
  user-space crashes from `tools/coredumpctl.txt`.
- Windows: the System and Application events (`Display` 4101 is a TDR; `Application Error` and
  `Windows Error Reporting` events are crashes), the graphics event channels and the WER kernel
  reports. `wevtutil` dates without a zone are read as local time at the offset in
  `system/clocks.txt`.
- Both: the start of the collection.

Kernel log lines from the journal carry their wall-clock time. Lines read from `/dev/kmsg` carry
only the printk stamp, which stops while the host is suspended; they are mapped with
`system/clocks.txt` (realtime minus the monotonic time since the stamp). That is exact after the
last resume, and before it when the boot had one suspend whose end is in the log; other lines from
before a resume are marked `~`, and the header says by how much they may be late. At most 2000
events are written (the first 200 and the last 1800), and at most 10000 are taken from one entry.
`results.txt` gets one line: the number of events and the times of the first and last GPU error.

## Manifest

`manifest.json` (schema 1) lists every source, whether it was collected, and what explains the
bundle: which tool wrote it, on what, with which options.

Top-level keys:

| Key | Type | Present | Meaning |
|---|---|---|---|
| `schema` | integer | always | The manifest format; currently `1`. |
| `tool` | object | always | `version` always; `describe`, `commit` and `built` (UTC build time) when the build recorded them; `path` of the running executable when the OS reports it (redacted). |
| `created` | string | always | UTC time collection started, ISO-8601 to the second. |
| `os` | string | when known | Operating system description, redacted. |
| `profile` | string | always | `minimal`, `default` or `full`. |
| `since_minutes` | integer | only with `--since` | The time window in minutes. |
| `devices` | array | when GPUs were selected | PCI addresses of the GPUs included. |
| `redaction` | array | always | The active rules: `serials`, `hostname`, `users`, `addresses`. Empty with `--no-redact`. |
| `compression` | string | always | `deflate` or `stored`. |
| `identity` | string | only when degraded | `partial`: see [Privacy](#privacy). |
| `xpu_smi` | object | when `xpu-smi` was found | `path` of the executable and `version`, the version line of `xpu-smi -v`. |
| `sources` | array | always | One entry per source, or per file of a source that produces several (the PMT crash logs, the coredumps), in collection order. |

Keys of each entry of `sources`:

| Key | Type | Present | Meaning |
|---|---|---|---|
| `path` | string | always | The entry in the archive. A path ending in `/` is a directory source; `files` counts what it holds. |
| `status` | string | always | `collected`, `truncated`, `skipped`, `timed_out` or `failed`. |
| `via` | string | when a command or file produced it | The command line, file or interface the data came from (redacted). |
| `gate` | string | when a denial caused a skip or truncation | The access that was missing: `kernel_log`, `device_access`, `root`, `sys_admin` or `elevated`. |
| `reason` | string | when not `collected` | Why, in the tool's own words or the OS error text. Not redacted. |
| `exit` | integer | when a command exited non-zero | The exit code; a process killed by a signal is 128 plus the signal. |
| `bytes` | integer | when not zero | Bytes written to the archive, after the size cap and redaction. |
| `files` | integer | when not 1 | Files written by a directory source; `0` when none. |
| `denied` | integer | when not 0 | Files of a directory source that were denied. |
| `ms` | integer | always | Wall time of the whole source, in milliseconds. |

Status values:

- `collected`: the source was read completely and written to the archive.
- `truncated`: part of the source is in the archive. Either it reached its size cap, or part of a
  directory or command output was denied (`reason` says how many files, for example `4 of 156 files
  denied; needs root`, and `gate` the access that would give the rest), or only the end of a file
  was kept.
- `skipped`: nothing was written and `reason` says why: the access was denied (with `gate`), the
  file or tool is absent (`not present`, `<tool> not installed`, `xpu-smi not found`), the kernel or
  this `xpu-smi` does not support it, there was nothing to collect, redaction withheld it, an
  earlier read of the same group hung (below), or the deadline was reached (`collector deadline
  reached`).
- `timed_out`: the source did not finish within its time limit, or a file read did not return within
  5 seconds.
- `failed`: the source ran and produced no usable result: a non-zero exit with no output, an error
  other than a denial, or the archive could not take the file.

An excerpt of a manifest written by an ordinary user on a Linux workstation with one GPU
(`--minimal`; entries omitted). It is already redacted:

```json
{
  "schema": 1,
  "tool": {
    "version": "0.1.0",
    "describe": "4e9a9d4",
    "commit": "4e9a9d416d79",
    "built": "2026-11-10 16:29:32 UTC",
    "path": "/usr/local/bin/xe-bug-report"
  },
  "created": "2026-11-10T16:37:22Z",
  "os": "Ubuntu 24.04.3 LTS, Linux 7.2.0-generic x86_64",
  "profile": "minimal",
  "devices": ["0000:03:00.0"],
  "redaction": ["serials", "hostname", "users", "addresses"],
  "compression": "deflate",
  "xpu_smi": {
    "path": "/usr/bin/xpu-smi",
    "version": "Version: 2.0.1.20250225"
  },
  "sources": [
    {
      "path": "xpu-smi/version.txt",
      "status": "collected",
      "via": "xpu-smi -v",
      "bytes": 138,
      "ms": 329
    },
    {
      "path": "system/os-release",
      "status": "collected",
      "bytes": 400,
      "ms": 4
    },
    {
      "path": "system/dmi-serials/",
      "status": "skipped",
      "reason": "withheld because it cannot be redacted; use --no-redact",
      "ms": 0
    },
    {
      "path": "kernel/kmsg.txt",
      "status": "collected",
      "via": "journalctl -k -b 0 -n 200000 --no-pager -q -o json --output-fields=MESSAGE,_SOURCE_MONOTONIC_TIMESTAMP,_BOOT_ID",
      "bytes": 3430187,
      "ms": 4706
    },
    {
      "path": "devices/0000-03-00.0/sysfs/",
      "status": "truncated",
      "gate": "root",
      "reason": "4 of 156 files denied; needs root",
      "bytes": 1039,
      "files": 152,
      "denied": 4,
      "ms": 517
    },
    {
      "path": "devices/0000-03-00.0/ras-counters.json",
      "status": "skipped",
      "via": "drm-ras generic netlink",
      "reason": "kernel has no drm-ras interface",
      "ms": 3
    },
    {
      "path": "pci/0000-03-00.0/lspci-vvv-0000-03-00.0.txt",
      "status": "truncated",
      "via": "lspci -vvv -nn -s 0000:03:00.0",
      "gate": "sys_admin",
      "reason": "needs root or CAP_SYS_ADMIN",
      "bytes": 715,
      "ms": 55
    },
    {
      "path": "xpu-smi/discovery.json",
      "status": "collected",
      "via": "xpu-smi discovery -j",
      "bytes": 407,
      "ms": 502
    }
  ]
}
```

Triage tips. Start with the manifest, not the files:

```sh
unzip -p bundle.zip manifest.json | jq -r '.sources[] | select(.status != "collected") | [.status, .gate // "-", .path, .reason // ""] | @tsv'
```

`system/id.txt` shows which user, groups and capabilities the collection ran with, so a pile of
`skipped` `root` rows from an unprivileged run is expected, not a finding. `exit`, `via` and
`reason` of a `failed` source tell what the child printed or why it could not start.

## Hang safety and signals

A GPU problem often comes with a hung driver, and a hung read must not hang the collection.

- Every file read runs on a helper thread with a limit (5 seconds), except a few reads that can
  take longer (the `--nvm` flash copy, the `--trace` file and the kernel trace buffers among them),
  which are bounded by their row's time limit instead. Every child process has a time limit of its
  own (10 seconds by default; longer for the slow sources) and is killed with its whole process
  group (Linux) or job object (Windows) at the limit.
- Sources are grouped: the live reads of one GPU form a group, and its saved dumps, its telemetry
  and crash-log regions and its `--nvm` copy one each; the Level Zero checks and the OpenCL compile
  check form one; on Linux the user-mode tools (`vulkaninfo`, `eglinfo`, `clinfo`, `vainfo`, ...)
  form another, the scan for processes that hold the GPU open, the DRM master lookup and the
  activity sample a third and the reading of the user's home and working directory files a fourth,
  because those open the render node, read driver statistics or may stall on a network file system;
  `--probe`, `igsc`, the BMC tools, the kernel trace buffers and the `--trace` rows have one each, as
  does each `--pid` process and each `--attach` path; all the others (host files, other host tools)
  form the last. When one read in a group does not return in time, the helper is abandoned, that
  source is recorded as `timed_out`, and the remaining sources of the group are skipped with `an
  earlier read in this group did not return within 5 s` instead of hanging too. A child process that
  runs into its time limit does the same for its group, except in the shared host group. Sources of
  other groups are collected normally.
- A GPU that has stopped answering fails fast, not slowly: after 3 reads in a row of one GPU's group
  that fail with an I/O error (`EIO`, `ETIMEDOUT`, `ENXIO`, or `ENODEV` from a sysfs attribute),
  the rest of that GPU's group is skipped with `the device stopped answering: 3 reads failed with
  I/O errors`. A read that succeeds starts the count again; `ENODEV` from a driver file for
  hardware the GPU does not have (the eDP files of a GPU without eDP) is not counted; the host and
  tool groups are not affected. The device coredumps and the i915 error state in `dumps/<dev>/` are
  saved data, not reads of the hardware, and have a group of their own, so they are still collected.
  The firmware crash logs have a group of their own too, but they are read through the driver, so
  the GPU-state check skips them on a GPU that failed or has no driver. Linux only.
- `--timeout` bounds the whole run (default 600 seconds, `0` disables it). When it is reached, the
  remaining sources are recorded as `skipped` ("collector deadline reached") and the archive is still
  finished and written.
- `--probe` is the only source that submits work to the GPU. It runs in a child process (the
  `xe-bug-report` executable started again with an internal argument) that loads
  `libze_loader.so.1` itself; the collector links no GPU library. The child waits at most 5 seconds
  for each fill, writes each step as it finishes it, and is killed with its process group after 10
  seconds, so a driver call that never returns costs the child, never the collection; the report
  then says which call it was in. It ends without running the driver's exit handlers, which can hang
  on a wedged GPU. A child in uninterruptible sleep in the driver cannot be killed (see below); the
  collector stops waiting for it about 2 seconds after the kill. `tools/level-zero.txt` and
  `tools/level-zero-metrics.txt`, `tools/level-zero-build.txt` and `tools/opencl-build.txt` load
  the driver the same way, each in a child of its own that submits nothing, killed after 15, 20, 30
  and 30 seconds.
- `--trace` waits for the recording before the collection. Each recorder call has a limit:
  `trace-cmd start`, `stop` and `reset` and `wpr -start` 60 seconds, `trace-cmd extract` and
  `wpr -stop` 3 minutes. While it records and stops, Ctrl+C (SIGINT and SIGTERM on Linux, Ctrl+C
  and Ctrl+Break on Windows) is caught and ends the recording early, so an interrupted run never
  leaves a system-wide trace recording.
- Before the first source runs, the GPU states are read (see [GPU state](#gpu-state)); that
  step has a limit of 35 seconds, or what `--timeout` leaves. When it is not met, or it fails, every
  source that goes through a GPU is skipped (it is the likely cause of the hang) and `results.txt`
  says `GPU state: detection timed out` or `GPU state: detection failed`.
- If the main thread is stuck somewhere no limit covers, a backstop thread ends the process with
  exit code 124 sixty seconds after the deadline, after removing `<output>.partial`.
- A child process in uninterruptible kernel sleep cannot be killed. After a backstop exit, children
  are not tracked: on Linux a child may keep running; on Windows children are in a kill-on-close
  job that normally ends with the process, but one that escaped the job (it was started in the
  instant between spawn and assignment) may outlive the exit.
- There is no signal handler, except the Ctrl+C handler of `--trace` while it records. SIGTERM,
  SIGINT or SIGHUP end the process at once and leave `<output>.partial` (and a command output
  directory in the temporary directory) behind. An incomplete archive is never renamed into place:
  move the `.partial` file away or delete it, and run again. The archive is flushed to disk before
  the sources that can crash the host (`--probe`, and the tools that open every GPU), so when the
  host itself goes down during the run, `<output>.partial` holds every entry written up to the last
  flush; it is empty when the host went down before the first one. It has no central directory at
  its end, but `bsdtar -xf <output>.partial` extracts those entries (and then reports an error at
  the end of the file); entries written after the flush may be missing or cut short. A run with the
  same `--output` refuses to start while the file exists, so move it away first.
- The report goes to stdout. `--json` replaces it with the JSON result and prints nothing else;
  stderr carries only errors, warnings and, with `--verbose`, progress.

### GPU state

On a GPU whose GT no longer answers, an xe read that takes forcewake raises a kernel `WARN` (a
panic when `panic_on_warn=1`) and an uncorrectable PCIe error; on a card whose firmware is not up,
a platform telemetry read gets no completion and can take the card off the bus. So on Linux the
tool works out the state of every Intel GPU before it reads one, from the driver binding, the
kernel log (`/dev/kmsg`, or `journalctl -k` when that is denied) and, for a GPU that is awake, the
first bytes of its PCI configuration space. The kernel log is followed during the run, and a GPU can
only get worse: a failure seen late is honoured, a recovery seen late is not. When `/dev/kmsg` is
not readable and the log comes from `journalctl`, it is read once, before the first source (the
newest 64 MiB of it); during the run only the config space check is repeated. A read that does not
answer in time (the power state or config space of a GPU) marks that GPU `failed`, and a
`panic_on_warn` that cannot be read counts as set.

| State | Meaning | Read through its driver (sysfs, display, debugfs, GuC log, firmware crash logs, `drm-ras`, the `--nvm` flash copy) | Opened by tools that use every GPU (`clinfo`, `vainfo`, Level Zero, Vulkan, `xpu-smi`, `fdinfo` readers, the management engine files of `system/platform-devices.txt`, `--probe`) |
|---|---|---|---|
| `ok` | nothing in the kernel log against it | read | run |
| `wedged` | the driver gave up on it and blocks work, or it is in survivability mode | read, unless `panic_on_warn=1` | run, unless `panic_on_warn=1` |
| `failed` | the GT or the PCIe link does not answer, a PCI error recovery did not finish, PCODE timed out, or the config space reads all ones | skipped | skipped |
| `without driver` | the driver's probe failed | skipped | run |
| `other driver` | bound to a driver other than xe and i915 (for example `vfio-pci`) | read | run |

A skipped source is `skipped` in the manifest with the GPU and the log line that decided it, and
one failed GPU stops the tools that open every GPU, even when `--device` named another. What does
not touch the GPU is always read: runtime power state, links, BARs, IOMMU, `lspci`, the kernel log,
the device coredumps and the i915 error state (saved buffers), `system/igsc.txt`, packages.

`system/gpu-states.txt` is written last: its first line is the count of GPUs per state and the ones
that are not `ok` (it is repeated in `results.txt` and the report), then one block per GPU with its
driver, state, the kernel log lines that decided it and, when `--device` was given, whether it selected the GPU, and the
`panic_on_warn` setting. With `--ignore-gpu-state`, or when the detection timed out or failed, it is `skipped`. `--ignore-gpu-state` turns
all of this off.

## Troubleshooting

| Symptom | Cause and fix |
|---|---|
| `needs ...` lines, or `denied even with root privileges`, in the report | Missing access: see [Access required](#access-required). The bundle is usable as it is; the manifest says what is missing. |
| every `xpu-smi/*` source `skipped`, `xpu-smi not found` | `xpu-smi` is not on PATH or beside `xe-bug-report`. Install it, or pass `--xpu-smi <path>`. The rest of the bundle is unaffected. |
| a source is `timed_out`, later ones `an earlier read in this group did not return` | The device or its sysfs/debugfs hung. That is itself the finding; check `kernel/kmsg.txt` for resets and timeouts. |
| `<path> already exists` (exit 1) | The tool never overwrites. Choose another `--output` or remove the file. |
| `No Intel GPU with PCI address ... was found` (exit 1) | Check the address with `lspci -nn` and write it as `dddd:bb:dd.f`; or drop `--device`. |
| `wpr -start` fails in `tools/gpu-trace.txt` | Another WPR session is usually recording. Stop it with `wpr -cancel` (or save it with `wpr -stop <file>`) and run again. |
| `trace-cmd start` fails in `tools/gpu-trace.txt` | Another tracer (perf, another trace-cmd) may hold tracefs. Stop it, or run `trace-cmd reset`, and run again. |
| `the collection did not finish in time` (exit 124) | The backstop fired. Re-run with `--minimal`, a larger `--timeout`, or `--timeout 0`. |
| a `<output>.partial` file is left | The run was killed by a signal or the host crashed. It may hold the entries written before the last flush (`bsdtar -xf <output>.partial`; see [Hang safety](#hang-safety-and-signals)). Move it away or delete it, and run again. |
| `--since` finds nothing | `no kernel messages in the last <window>` is a result, not an error: the kernel logged nothing in that window. |
| `identity: partial` in the manifest | The name lookup timed out; a fully qualified host name may remain in the text. Review before sharing. |
| `xe-bug-report: warn: --xpu-smi <path>: not an existing file` | The `--xpu-smi` path does not exist; the `xpu-smi` sources are skipped. |

To check an archive: `unzip -t bundle.zip`. To see what a run would collect before running it:
`xe-bug-report --list --full`.

Other tools that complement the bundle:

- The Intel System Support Utility (SSU, from Intel's download center) writes the system report
  Intel customer support usually asks for, on Windows and Linux. Attaching both answers the
  questions of either side.
- For a GPU hang, or a timeout detection and recovery (TDR) on Windows, `--trace <seconds>`
  records a system-wide trace while the problem is reproduced (see [Usage](#usage)). Open
  `tools/gpu-trace.dat` with `trace-cmd report` or KernelShark, and `tools/gpu-trace.etl` in
  GPUView or Windows Performance Analyzer. On Windows, `kernel/etw-providers.txt` lists the
  providers such a trace can record.

### Application traces (unitrace)

`unitrace`, from Intel's [PTI-GPU](https://github.com/intel/pti-gpu) tools, traces one application
through Level Zero, OpenCL and SYCL: each API call with its time, and each kernel and copy as it ran
on the device. It is the per-application view that `--trace` does not give. The bundle records its
version (`tools/unitrace-version.txt`) but does not run it: unitrace starts the application itself,
so run it by hand around the program that fails, in an empty directory, and attach the result:

```sh
mkdir unitrace-out && cd unitrace-out
unitrace --chrome-call-logging --chrome-kernel-logging --output-format json ./app <arguments>
cd .. && xe-bug-report --attach unitrace-out
```

Caveats:

- unitrace launches the application and slows it down (every API call is intercepted and device
  timestamps are taken), so a hang that depends on timing may not happen under it. Record the same
  failure with `--trace` too.
- `--output-format json` writes Chrome trace files (`.json`), which open in
  [Perfetto](https://ui.perfetto.dev) or `chrome://tracing`. Without it unitrace 2.4 and later
  write a Perfetto protobuf trace (`.pftrace`): smaller, but binary, so `--attach` copies it
  without redaction. Traces grow quickly: `--attach` takes files up to 16 MiB and 64 MiB in all,
  and what does not fit is listed as `skipped`. Keep the run short, or share a larger trace
  separately.
- The `.json` files are text and are redacted like other attachments (re-indented, still valid
  JSON), but they name the application's kernels and functions and can hold its arguments; review
  them before sharing.
- unitrace covers the Level Zero, OpenCL and SYCL runtimes of one process only; Vulkan, media and
  other processes are not in it.

## Development

Design, data flow and security model: [docs/architecture.md](docs/architecture.md). Build, test,
commit and release rules: [CONTRIBUTING.md](CONTRIBUTING.md). License: MIT
(`LICENSE`).
