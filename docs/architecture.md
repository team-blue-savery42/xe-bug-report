<!-- SPDX-License-Identifier: MIT -->
# Architecture

How `xe-bug-report` is built, and why. This document covers:

- what the tool collects, and from where;
- how it starts other programs;
- what keeps it from hanging or harming the machine;
- what keeps the bundle safe to share;
- which of its interfaces are stable, and the contracts between its parts;
- where it is going.

It is for engineers who are adopting, packaging or extending the tool. The
[README](../README.md) is the reference for options, files and formats. This document explains the
design behind them, and links to the README for detail.

The diagrams are [D2](https://d2lang.com) sources in [`architecture/`](architecture/). Run
`scripts/diagrams.sh` to render them to SVG. Each SVG has a light and a dark theme, and follows your
colour scheme.

## Contents

- [Scope](#scope)
- [System context](#system-context)
- [Components](#components)
- [Interfaces](#interfaces)
- [A run, end to end](#a-run-end-to-end)
- [Sources as data](#sources-as-data)
- [How data is read](#how-data-is-read)
- [Child processes](#child-processes)
- [Hang safety](#hang-safety)
- [Security model](#security-model)
- [Privacy and redaction](#privacy-and-redaction)
- [Output](#output)
- [Quality, build and release](#quality-build-and-release)
- [Extending the tool](#extending-the-tool)
- [Known limits](#known-limits)
- [Future work](#future-work)

## Scope

`xe-bug-report` collects diagnostics for Intel GPU problems on Linux and Windows (x86-64). You run
it once, on the machine that has the problem, and it writes a zip archive. The archive holds the
firmware, kernel driver, GPU runtime, tool and host state a bug report needs, all captured at one
moment. Bring-up problems often cross those layers. The evidence is needed most on machines where
the GPU stack no longer starts.

What it does:

- **Collects.** About 130 sources on Linux and 60 on Windows. Rows marked `<dev>` in the
  [source table](../README.md#what-is-collected) repeat for each GPU. The sources cover kernel and
  device state, logs, PCI state, package lists, the output of installed tools, and checks of the
  GPU runtime.
- **Redacts and records.** Redaction is on by default. `manifest.json` records what was collected,
  what was not, and why.
- **Runs with any rights.** As a normal user, under `sudo`, or from an elevated prompt. With fewer
  rights it collects less, and says what each missing source needs.
- **Finishes on a broken machine.** A wedged driver, a hung filesystem or a missing tool costs one
  source or one group of sources, not the run.
- **Compares bundles.** `xe-bug-report diff a.zip b.zip` shows what changed between two bundles.

What it does not do:

- **It doesn't configure the system.** It changes no settings, loads no modules and resets no
  device. It writes only its archive and its own temporary directories, with three exceptions:
  - `--probe` submits a small memory fill to the GPU.
  - `--trace` records a system-wide trace.
  - The metrics check (in the default profile) opens a short metric stream through the kernel's
    observation interface, then closes it.
- **No daemon, no monitoring, no telemetry.**
  - It opens no network connection and makes no DNS query.
  - Its only socket is a netlink socket to the kernel, used to read the `drm-ras` counters.
- **No upload.** The engineer decides where the archive goes.
- **No GPU library in the collector.** Level Zero and OpenCL are loaded only by short-lived child
  processes.
- **It doesn't parse firmware blobs.**
  - The `--nvm` flash image is copied as it is, and described by size and SHA-256.
  - Firmware crash logs are copied as the kernel provides them.
  - `xpu-smi` is asked to decode its own crash logs.
- **No application tracing.** [`unitrace`](../README.md#application-traces-unitrace) does that,
  and its output can be added with `--attach`.

What it leaves on disk:

- One archive. With `--trace`, a trace too large for the archive (over 512 MiB) is also copied next
  to it, as `<output>.dat` on Linux or `<output>.etl` on Windows.
- Nothing else after a normal run. Its temporary directories are private, and removed at the end.
- A run that fails or is killed can leave more behind:
  - The trace is recorded before the output path is checked, so an exit 1 can leave the oversize
    trace copy.
  - A backstop exit (124) removes `<output>.partial` and the command output directories. It
    doesn't remove the trace copy or the trace's temporary directory.

Footprint:

- **Binary.** One binary. It needs glibc and `libgcc_s` on Linux, at the glibc version of the
  package's distribution; the portable tarball needs glibc 2.28 or newer. On Windows it needs
  nothing beyond Windows itself.
- **Packages.** The Linux packages are 1.1 to 1.5 MiB.
- **Dependencies.** 11 direct dependencies per target (12 in all), about 45 crates in the graph,
  none with a C build.
- **Bundle size.** A default bundle is typically a few hundred KB. Each of the following adds data,
  up to a cap of its own (see [Known limits](#known-limits)): `--full`, `--nvm`, `--attach`, and the
  management controller output.

## System context

![System context](architecture/context.svg)

The tool gets its data in three ways, in order of preference:

1. **Kernel interfaces, read directly (Linux).**
   - What: sysfs, procfs, debugfs, tracefs, `/dev/kmsg`, PCI config space, the `drm-ras` netlink
     family and the read-only MTD nodes.
   - Why first: this path is the most robust, and needs no extra software.
2. **Installed tools, as child processes.**
   - On Linux: `xpu-smi`, `lspci`, `journalctl`, `clinfo`, `vulkaninfo`, the package managers, and
     others.
   - On Windows almost everything comes this way: `reg` for the registry, PowerShell for WMI and
     PnP, `wevtutil` for event logs, and other built-in tools.
   - Every tool except those built into Windows is optional. Depending on the row, a missing tool
     either leaves its sources `skipped` with `<tool> not installed`, or leaves the rows out of the
     table, as for `iclg` and `igsc`.
3. **The GPU runtime, in a child process.**
   - What: the Level Zero enumeration, the metrics check, the compile checks and `--probe`.
   - How: they load the runtime themselves, in a copy of `xe-bug-report` started for that purpose.
     The runtime is never loaded into the collector.

## Components

![Crate modules](architecture/components.svg)

| Part | Modules | Role |
|---|---|---|
| Entry | `main.rs`, `cli.rs`, `config.rs`, `diff.rs` | Arguments, configuration file, deadline and backstop. `main.rs` also starts the internal child modes, and hands the writer this OS's services. `diff.rs` implements `diff`. |
| Sources | `sources/` | *What* to collect: the table of source rows for each OS, the code that parses what they read, the Linux GPU-state gate, and `PLATFORM`, the OS's services for the writer. |
| Bundle | `bundle/` | *How* to collect: the source model, the per-source pipeline, and the files derived from the collected entries (`timeline.txt`, `results.txt`, `manifest.json`). |
| Output | `redact/`, `archive/` | Redaction rules, and a zip writer and reader written in this crate. |
| Foundations | `guard.rs`, `procio/`, `sys/` | Timed helper threads. Bounded reads and child processes. PATH policy and private temporary directories. `sys/` holds all the `unsafe` code. |
| Utilities | `error.rs`, `units.rs`, `timefmt.rs`, `pci.rs`, `sha256.rs`, `build_info.rs`, `diag.rs`, `kernel_log.rs` | Shared types and helpers. `kernel_log.rs` picks the GPU lines out of a Linux kernel log. |

### Dependencies between the parts

The parts form a stack, with no cycles. Each uses only its own level and the levels below it:

1. `main.rs` (the composition root) and `cli.rs`, `config.rs`, `diff.rs`.
2. `sources/`: the tables, the builtins and the GPU-state gate.
3. `bundle/`: the source model, the collector, the writer and the derived files.
4. `redact/`, `archive/`, `guard.rs` and `procio/`.
5. `sys/` and the utilities, `kernel_log.rs` among them.

What keeps it a stack:

- **`main.rs` hands the writer the OS's services.** `write_bundle` takes a `Platform`, a struct of
  plain functions: the table, the gate detection and its limit, the kernel log's clock, the
  machine's names, the OS description and the `xpu-smi` version. `sources::PLATFORM` is this OS's
  set. `bundle/` never imports `sources/`, and the tests pass a `Platform` that touches nothing on
  the host.
- **The read types live with the reads.** `Keep`, `ReadOutcome` and `ReadResult` are defined in
  `procio/`, and `bundle/source.rs` re-exports them as part of the `Reader` contract. The Unix errno
  check for a device that stopped answering is `ReadResult::is_device_io_error`, so the collector
  has no per-OS code.
- **The kernel-log matchers are shared text functions.** `kernel_log.rs` decides which kernel log
  lines are GPU errors and firmware lines. The Linux kernel log sources and `timeline.rs` both use
  it, and it builds on every OS.

One coupling is by name, not by import: `timeline.rs`, `results.rs` and `diff.rs` read entries by
their names and formats (`kernel/kmsg.txt`, `kernel/system-events.txt`, ...), from both OSes.
[Future work](#cleaning-up-the-dependencies) proposes how to remove it.

### Design choices

- **A data table, not a script.**
  - Each source is a value (see [Sources as data](#sources-as-data)).
  - The collector, `--list`, the manifest and the golden tests all read the same table, so they
    can't disagree.
- **One collection thread, plus helper threads.**
  - There is no async runtime. The sources run one after another, in table order.
  - Every read, directory listing, child process and builtin runs on a helper thread with a time
    limit. A helper that misses its limit is abandoned.
  - Some steps run unguarded on the main thread: the PATH lookups and the configuration file check
    before the collection, and the archive writes. The backstop thread covers those (see
    [Hang safety](#hang-safety)).
- **`unsafe` stays in `sys/`.**
  - It is denied crate-wide. Only the modules under `sys/` allow it: the `libc` and `windows-sys`
    wrappers, `dlopen`, and the Level Zero and OpenCL bindings.
  - Every `unsafe` block has a `// SAFETY:` comment.
- **No panics on input.**
  - `unwrap` and `expect` are denied outside tests.
  - Kernel files, tool output and file names are parsed with bounds, and non-UTF-8 text is converted
    lossily.
  - If a source panics anyway, `catch_unwind` turns that into one `failed` row with
    `internal error`.

## Interfaces

### External interfaces and their stability

| Interface | Defined in | Stability |
|---|---|---|
| Exit codes: 0 written, 1 failed (no archive written), 124 backstop | [README](../README.md#exit-codes) | Stable. On 124 only a line on stderr is printed, even with `--json`. An output that exists or cannot be created fails before the trace is recorded. A later failure (a write error, or 124) can leave an oversize trace copy next to the output path. |
| `--json` result and error objects | README, `bundle/summary.rs` | Stable keys and meanings. A key may be added. |
| `manifest.json`, schema 1 | [README](../README.md#manifest), `tests/golden/manifest-keys.txt` | Versioned. A new optional key may be added within schema 1. Removing, renaming or retyping a key raises `schema`. |
| `status`, `gate` and `redaction` values in the manifest | README | Stable, part of schema 1. |
| Configuration file syntax and trust rules | [README](../README.md#configuration-file) | Stable. Unknown sections are ignored with a warning, so a newer section doesn't break an older tool. An unknown key in `[search]`, or a key outside a section, is an error (exit 1). |
| Command-line options | README | Stable. An option may be added. |
| Bundle entry names (`kernel/kmsg.txt`, ...) | README source tables | Stable by convention only. Scripts, `diff`, `timeline.txt` and `results.txt` find entries by name. A rename silently empties a `diff` section or a timeline source across versions. `diff` doesn't check the schema. |
| `result:` lines | `bundle/results.rs` | Stable convention. The first run of consecutive `result: ` lines within the first 64 lines of any UTF-8 entry, taken after redaction. |
| Report text, `results.txt` and `timeline.txt` layout | `bundle/summary.rs`, `results.rs`, `timeline.rs` | For people, not for parsing. |
| Self-child arguments and their output protocols | `CHILD_ARG` in each child module | Internal; they may change in any release. |
| The Rust library (`xe_bug_report`) | `src/lib.rs` | Internal. The crate is published so `cargo install` works, and its modules are `pub` so the binary and the tests can share them. There is no promise of API stability. |

### Internal contracts

These are the interfaces between the parts, for anyone extending the tool. The signatures are
shortened.

**Source table → collector**

```rust
pub fn sources(options: &SourceOptions) -> Vec<Source>   // sources/mod.rs; filtered by profile
pub enum Spec { File { path }, Tree { root, patterns }, Command { argv }, XpuSmi { args }, Builtin(Builtin) }
pub type Builtin = Box<dyn Fn(&dyn Reader) -> Vec<Produced> + Send + Sync>;
pub trait Reader: Sync { fn read(&self, path: &Path, max: Bytes, keep: Keep) -> ReadResult; }
```

- **`SourceOptions`** is everything the table depends on: profile, selected devices, `--pid`,
  `--probe`, `--nvm`, attachments, samples, the window, the `xpu-smi` path and the trace. The
  writer adds the start times after the GPU-state detection. A `GateHandle` is a slot written once,
  so that the states row, built before the gate exists, can read the gate later.
- **`Reader::read`** runs in the row's guard group with a 5 s limit:
  - It never blocks longer, and never panics.
  - A hang, or a group that is already open, comes back as `ReadOutcome::Failed`, with the reason
    in `error`.
  - In a `device:*` group, three I/O errors in a row (EIO, ETIMEDOUT, ENXIO) open the group.
- **A builtin runs on a helper thread of its own,** limited by the row's `timeout`, cut short at
  the `--timeout` deadline:
  - If it misses the limit, the row is `timed_out` and the thread is abandoned. The row's group is
    not opened.
  - It reads files through the `Reader`. A few builtins read with `read_file_bounded` directly,
    because a single read may take longer than 5 s (`--nvm`, the trace file, tracefs buffers,
    `ocloc`) or for a small host file. Those reads skip the 5 s limit and the I/O-error counting,
    and rely on the builtin's own limit.
  - Anything else it does must be bounded by itself: listing directories, `stat`, reading links,
    starting children with `run_child*` (which take a timeout), reading `/dev/kmsg` with
    `read_nonblocking_bounded`. Its own limit is the only backstop for those.
- **`Produced` is one output entry.**
  - Its data is delivered only when it is `Collected`, or `Truncated` with data. Data on `Skipped`
    or `Failed` is dropped.
  - A reason that starts with `needs ` attaches the row's `gate`.
  - `rel_path` must be a valid entry name: relative, with `/` separators, no `.` or `..` segments.
    It must also be unique in the bundle, and not one of `timeline.txt`, `results.txt` or
    `manifest.json`. Otherwise the output becomes `failed`.
  - A builtin that panics becomes `failed`.

**Collector → writer**

```rust
pub fn collect(sources: Arc<[Source]>, options: &CollectOptions,
               sink: &mut dyn FnMut(&str, &[u8]) -> Result<(), Error>,
               checkpoint: &mut dyn FnMut() -> Result<(), Error>) -> Result<Vec<Artifact>, Error>
```

- Both callbacks run on the collection thread, one call at a time.
- **The sink** receives each entry exactly once, under a valid, unique name, with its final bytes:
  filtered, capped and redacted. The writer's sink also feeds `results.txt` and `timeline.txt`,
  which is why both are built only from redacted data.
- **The checkpoint** syncs the archive. It is called before a row marked `checkpoint`, and before
  the first `Touch::AllGpus` row, but only when that row will actually run.
- The first error from either callback stops the collection, and `collect` returns it.
- **`write_bundle(&BundleRequest, &Platform) -> Result<BundleResult, Error>`** is the top-level
  entry point. `BundleRequest` has the output path, the `SourceOptions`, the redaction `Rules`, the
  deadline and `ignore_gpu_state`. `Platform` holds the OS's services as plain functions:

  ```rust
  pub struct Platform {
      pub table: fn(&SourceOptions) -> Vec<Source>,
      pub device_gate: fn(&SourceOptions, bool) -> Option<Arc<dyn DeviceGate>>,
      pub gate_limit: Duration,
      pub kernel_log_stamp: fn() -> Option<Duration>,
      pub identity: fn() -> redact::Context,           // may ask the name service; run guarded
      pub identity_without_lookups: fn() -> redact::Context,
      pub os_description: fn() -> String,              // run guarded
      pub xpu_smi_version: fn(&Path) -> Option<String>, // run guarded
  }
  ```

  The binary passes `sources::PLATFORM`. `write_bundle_with` and `write_bundle_with_gate` take a
  table (and a gate) of their own instead, for the tests.

**GPU-state gate**

```rust
pub trait DeviceGate: Send + Sync + Debug {
    fn refresh(&self);                          // take in what the kernel logged since; states only get worse
    fn verdict(&self, touch: Touch) -> Option<String>;  // None: run; Some(reason): skip
    fn report(&self) -> Option<String>;          // text of system/gpu-states.txt
}
```

- `verdict` doesn't block: it checks state that is already known.
- `refresh` is bounded, but it can wait. On Linux it reads `/dev/kmsg` without blocking, and reads
  the config space of each awake GPU with a 5 s limit.
  - The collector calls it when the guard group changes. So a source that could break a GPU belongs
    in a group of its own: otherwise the next source in the same group is not re-checked.
  - The states row's builtin also calls it, from its own thread. That is why the gate is `Sync`.
- The detection runs once, limited to 35 s or what is left of `--timeout`, whichever is shorter. If
  it hangs or panics, `UndecidedGate` takes its place and refuses every source whose `touch` is not
  `None`.
- Only Linux has a gate: `sources::device_gate` returns `None` elsewhere, and with
  `--ignore-gpu-state`.

**Guard**

```rust
impl Guard {
    pub fn bounded<T>(&self, group: &str, f: impl FnOnce() -> T) -> Option<T>;
    pub fn bounded_for<T>(&self, group: &str, limit: Duration, f: impl FnOnce() -> T) -> Option<T>;
    pub fn open(&self, group: &str);
    pub fn is_open(&self, group: &str) -> bool;
}
```

- `f` runs on a detached thread that is never joined.
- `None` means one of three things: the group was already open, `f` missed the limit, or `f`
  panicked.
- **A group opens when** a call misses its limit, or a helper thread can't be started, or the
  collector opens it explicitly. The collector does that after three I/O errors in a row in a
  `device:*` group. It also does it when a command times out outside the `host` group, unless the
  command's limit had been shortened by `--timeout`.
- **An open group stays open** for the rest of the run, and every later call in it returns `None`
  at once.
- A panic doesn't open the group.
- Group names are a convention. Only names that start with `device:` get the I/O-error counting.

**Child processes**

```rust
pub fn run_child(argv: &[String], timeout: Duration, max_output: Bytes) -> ChildResult;
// also run_child_in(.., dir, ..) and run_child_with_env(.., env: &[(&str, &str)], ..)
pub enum ChildOutcome { Exited(i32), TimedOut, NotFound, SpawnFailed(String) }
```

- **`Exited`** carries the exit code. A death by signal is 128 + the signal number, and -1 means
  the status is unknown.
- **The call returns within `timeout` plus about 2.2 s** once the child has started.
- **Starting the program can block before any timer runs,** so callers wrap the call in a guard.
  - The collector does this for `Command` and `XpuSmi` rows, with `timeout` + 3 s.
  - Builtins that start children are covered by the builtin's own limit.
- **On Unix,** a descendant that still holds the output pipe at the deadline turns the result into
  `TimedOut`.
- **`find_in_path`** uses the tool locations from the configuration file. They are set once, with
  `set_tool_locations`, before the first lookup.

**Self-child protocol (internal)**

- **Dispatch.** `main` checks `argv[1]` against each `CHILD_ARG` before parsing anything else:
  - `--level-zero-info-child`, `--level-zero-metrics-child`, `--level-zero-build-child`;
  - `--opencl-child` (Windows), `--opencl-build-child`;
  - `--level-zero-probe-child` (Linux).
- **Interface.** Each child is `fn child_main(out: &mut dyn Write) -> i32`. It writes one line at a
  time and flushes each line, so a killed child still shows how far it got.
- **Output.** The Level Zero children write tab-separated lines: `loader ok|error`,
  `fact <section> <key> <value>`, `call <section> <function> <code>`, and `end`. Any other line is
  kept as loader log. `--probe` has its own lines (`init`, `drivers`, `devices`, `device`, `step`,
  `copy`, `end`). The OpenCL children write their report directly.
- **A missing `end` means the child didn't finish.** The parent then names the last step and why
  the child stopped: killed at the deadline, a signal, or an exit code. The parent writes the
  `result:` lines; the child doesn't.
- **Exit.** Every child ends with `_exit` (`TerminateProcess` on Windows), skipping the driver's
  exit handlers, which can hang on a wedged GPU. The one exception is the probe child once it has
  nothing left on the GPU: it exits normally, so the runtime can stop its engine batches.
- **Limits.** The parent starts each child from a builtin: the Level Zero checks and the OpenCL
  compile check with `run_child_with_env`, the probe and the OpenCL listing with `run_child`. The
  builtin's limit is the child's deadline plus 10 s; for `--probe` it is 20 s.

**Redaction**

```rust
pub fn redact_text(data: &[u8], rules: &Rules, identity: &Context) -> Vec<u8>;
pub fn redact_json_bytes(data: &[u8], rules: &Rules, identity: &Context) -> Vec<u8>;
```

- `Rules` switches each rule on or off. `Context` holds this machine's host, domain and user names.
- An entry whose name ends in `.json` is parsed, redacted by key, and written out again
  pretty-printed. If it doesn't parse, text redaction is used instead.
- The rules run in a fixed order, and no rule's replacement token may match a later rule.

**Environment**

- **Read by the tool**, among others:
  - `XDG_CONFIG_HOME` and `HOME`, or `APPDATA` on Windows, to find the configuration file;
  - `SUDO_UID`, for the configuration file's trust check;
  - `PATH` and `PATHEXT`, to find tools;
  - `TMPDIR` (`TEMP` on Windows), for the private temporary directories;
  - the user and host name variables for redaction (on Windows also `COMPUTERNAME` and
    `USERDNSDOMAIN`);
  - the whole environment, filtered by an allowlist of GPU runtime and locale variables, for
    `system/env.txt`;
  - the runtime cache directory variables (`NEO_CACHE_DIR`, ...), to find the caches;
  - on Windows, the system folder variables (`SystemRoot`, `ProgramData`, `LOCALAPPDATA`, ...) and
    the processor architecture.
- **Set for every child:** `LC_ALL=C`.
- **Set for particular children:**

| Child | Variables |
|---|---|
| Level Zero enumeration | `ZEL_ENABLE_LOADER_LOGGING=1`, `ZEL_LOADER_LOGGING_LEVEL=debug`, `ZEL_LOADER_LOG_CONSOLE=1` |
| Level Zero metrics check | `ZET_ENABLE_METRICS=1`, `NEOReadDebugKeys=1`, `PrintL0MetricLogs=7` |
| Level Zero compile check | `NEO_CACHE_PERSISTENT=0` |
| OpenCL compile check | `NEO_CACHE_PERSISTENT=0`, `MESA_SHADER_CACHE_DISABLE=true` |
| `sycl-ls` trace | `SYCL_UR_TRACE=1` |
| `coredumpctl` | `TZ=UTC` |
| `wsl.exe` | `WSL_UTF8=1` |

- **Removed in elevated Windows runs:** eleven .NET profiler and start-up hook variables, and
  `PSModulePath` is reset (see [Child processes](#child-processes)).

## A run, end to end

![Sequence of one run](architecture/lifecycle.svg)

1. **Set-up** (`main.rs`):
   - Parse the arguments.
   - Arm the backstop thread. It counts from the deadline: `--timeout`, plus the `--trace`
     duration and its start and stop time. 60 s after the deadline it ends the process with exit
     code 124.
   - Load the configuration file. It is used only if it is trusted (see
     [Child processes](#child-processes)).
   - Enumerate the GPUs: from sysfs on Linux, within 5 s; with one PowerShell query on Windows,
     within 35 s (the query's own 30 s limit and time to stop it).
   - Check `--device`, `--pid` and `--attach`, and that the output can be created (the `.partial`
     file is made and removed again). If one fails, the run stops with exit 1 and writes nothing.
2. **Optional trace.** With `--trace`, the trace is recorded before the collection starts, so the
   collector's own activity is not in it.
3. **GPU states** (Linux): before any source runs, the gate works out each GPU's state from three
   things:
   - its driver binding;
   - the kernel log;
   - the first bytes of its config space.

   This step has at most 35 s. If it times out or fails, every source that goes through a GPU is
   skipped: whatever hangs is most likely that GPU.
4. **Collection** (`bundle/collect.rs`):
   - The rows run in table order. Each becomes zip entries and manifest records: one per row, or
     one per output for a builtin.
   - After the platform table come the `xpu-smi` views, the attachments, `--nvm`, `--probe`, the
     GPU-state report, and the kernel messages logged during the run.
   - So `--nvm` (a long read of the flash) and `--probe` (work submitted to the GPU) run after every
     other source except the last two, which report the state after them.
5. **Final entries.** `timeline.txt` and `results.txt` are built from the archived entries after
   redaction, without reading the host again. `manifest.json` is written last.
6. **Publish.**
   - The archive is written as `<output>.partial`, and synced.
   - When complete, it is put in place: with a hard link on Unix, which fails if the target exists;
     with a check and a rename on Windows.
   - An existing file is never replaced on purpose.
7. **Report.**
   - A summary goes to stdout, or the JSON result with `--json`. The summary has one line for each
     missing access, for example `needs root: 4 not collected`.
   - Exit code 0 means the archive was written, whatever was skipped.

## Sources as data

A row (`bundle::source::Source`) says what to read and how to treat it:

| Field | Meaning |
|---|---|
| `rel_path` | The entry name in the bundle, or a directory (ending in `/`) for sources that produce several files. |
| `spec` | How the data is obtained (see the kinds below). |
| `profile` | The smallest profile that includes the row: `minimal`, `default` or `full`. |
| `gate` | What a denial means: `kernel_log`, `device_access`, `root`, `sys_admin`, `elevated`, or none. The report and the manifest show it. |
| `group` | The guard group (see [Hang safety](#hang-safety)). |
| `touch` | What the source goes through: `None`, `Driver(bdf)` or `AllGpus`. The GPU-state gate decides by this. |
| `timeout` | The limit for `Command`, `XpuSmi` and `Builtin` rows, 10 s by default. `File` and `Tree` rows don't use it: each read gets 5 s, and a table test keeps their `timeout` at the default. |
| `max_bytes`, `keep` | Size cap, 16 MiB by default, per file for `Tree` rows. `keep` says whether the head or the tail is kept. |
| `content` | Text (redacted), binary, or decided per file: UTF-8 with no NUL bytes counts as text. |
| `identifying` | The data may identify someone in ways redaction can't catch (DMI serial numbers, the raw Windows event log). Withheld while redaction is on. |
| `keep_lines`, markers | A line filter, and output markers. A marker turns a run into "denied", "not supported by this xpu-smi build" or "no management controller on this card". |
| `available`, `unavailable_reason` | A cheap check before the source runs: CAP_SYS_ADMIN, an accessible render or MEI node, a usable IPMI device, an elevated token. Without a reason it is a privilege denial; with one it is a plain skip. |
| `checkpoint` | Sync the archive to disk before this source runs. |
| `why` | One line for `--list`. |

The kinds of `spec`:

| Kind | What it does |
|---|---|
| `File` | Reads one file, bounded. |
| `Tree` | Reads the regular files under a root that match its patterns. `*` matches within one path segment. There is no `**`. Symbolic links are never followed. |
| `Command` | Runs a program with a fixed argument vector. `{outdir}` in an argument becomes a private temporary directory, whose files are collected under the row's path. |
| `XpuSmi` | Like `Command`, for the `xpu-smi` that was found. |
| `Builtin` | Runs code that produces one or more entries (see [Interfaces](#internal-contracts)). Builtins do the parsing: SMBIOS, EDID, PCIe link chains, kernel-log extracts, GPU states, and the child-process checks. |

Files a command writes into its `{outdir}` are handled differently from its stdout:

- Each file is read up to 64 MiB. The row's cap and line filter don't apply.
- Names are cleaned to `[A-Za-z0-9._-]`. A repeated name gets `-2`, `-3`, ...
- The command's own output goes to `stdout.txt`.

A row that is not collected is still a row: the manifest lists it as `skipped`, `timed_out`,
`truncated` or `failed`, with the reason and the access it needs. So an empty bundle file is never
ambiguous.

The golden files in `tests/golden/` pin the table:

- For Linux, every row's profile, gate, path and purpose.
- For Windows, the paths and their order.

A change to a row changes a golden file in the same commit.

![What the collector does with one row](architecture/pipeline.svg)

Delivery order:

- The line filter runs first, then the size cap, then redaction. The cap drops the partial line at
  the cut, so redaction never sees half a serial number or half a host name.
- An entry whose name ends in `.json` is redacted by key, with text redaction as the fallback.

## How data is read

Where the kernel already exposes the data, a builtin parses it in the tool instead of running a
tool for it. Parsing in-process is bounded, needs nothing installed, and lets the tool leave out
identifying fields *structurally*, before there is text to redact:

| Data | Read from | Why in code |
|---|---|---|
| SMBIOS (BIOS, board, memory, slots) | `/sys/firmware/dmi/tables/DMI` | Never reads serial numbers, asset tags or the system UUID. `dmidecode` would print them. |
| Monitor EDID | the `edid` file of each DRM connector | Decoded to model-level fields. The raw EDID holds the monitor serial twice. |
| PCI config dump | `lspci -xxxx`, processed afterwards | The PCIe Device Serial Number capability is blanked to `xx`: no text rule can recognise it in hex. |
| GPU state | kernel log, config space | Pure logic in `gpu_state.rs`, tested with literal log lines. |
| RAS counters | `drm-ras` generic netlink | The code can build only three request types. The commands that clear counters or set thresholds can't be expressed. |
| Flash image (`--nvm`) | `/dev/mtd<N>ro` | Read-only nodes, capped per partition (64 MiB) and per GPU (128 MiB), each described by SHA-256. |
| Process context (`--pid`) | `/proc/<pid>`, `/proc/<pid>/root` | Nothing runs inside a container. The container's absolute symbolic links are resolved against its own root. The command line and working directory are never read. |
| Host and user names (Linux) | `/proc`, `/etc/passwd`, `/etc/resolv.conf` | No `getaddrinfo`, NSS or child process, so a stalled name service can't block the run. |

Tools run where they are the authority:

- `xpu-smi`;
- `journalctl`, which is the only way the journal is read;
- the package managers, which read local databases only and never refresh metadata;
- `lspci`, for its decoding;
- the user-mode loaders: `clinfo`, `vulkaninfo`, `sycl-ls`.

On Windows, most data comes from the built-in tools, through fixed PowerShell scripts passed as one
argument.

Read-only access is enforced in each source's code:

- debugfs is read through an allowlist of patterns, and a denylist of names whose opening can change
  device state.
- tracefs is only read. A recording someone else started is copied, never stopped.
- `igsc` runs only its `list-devices` and `version` subcommands.

## Child processes

![How a program is found and started](architecture/child-processes.svg)

No shell is involved anywhere. There are three kinds of child:

- **Table children:** the `Command` and `XpuSmi` rows.
- **Builtin children:** started by builtins. Examples: the GPU-runtime checks, `lspci -xxxx`,
  `igsc`, `coredumpctl`, and `journalctl` for the history.
- **Set-up and finishing children:** started outside the collector. Each is bounded as follows:
  - The Windows GPU enumeration: a 30 s child limit, under the 35 s enumeration guard.
  - The gate's `journalctl`: within the gate detection's limit.
  - Windows' `reg query` for the machine's names: within the identity limit.
  - The manifest's `xpu-smi -v`: within 13 s.
  - The `--trace` recorders (`trace-cmd`, `wpr`): run on the main thread with their own timeouts.
    The start of a recorder is covered only by the backstop.

All of them go through `procio::run_child`:

- **Arguments.**
  - The argument vector is fixed when the row is built, from known values: PCI addresses, numbers,
    paths. No shell parses it.
  - PowerShell scripts are constants, or built from a number (the log window). They contain no
    double quotes, and are passed as one argument.
  - `argv[0]` is the name as written, except for a tool the configuration file places: that one
    gets its full path, because some tools find their installation from `argv[0]`.
- **I/O.**
  - stdin is null.
  - stdout and stderr share one pipe. It is read up to the row's cap, or up to 64 MiB for rows that
    keep the tail or filter lines, then cut.
  - `LC_ALL=C` keeps the output stable to parse.
- **Time.**
  - Each child has a limit: 10 s by default for a table child, set by its caller otherwise.
  - At the limit, the child's process group (Linux) or job (Windows) is killed.
  - Reaping is bounded at 2 s, because a child in uninterruptible kernel sleep can't be killed.
  - Starting a program can itself block, for example on a hung network filesystem. A table child's
    start is guarded with its limit plus 3 s. A builtin child is covered by the builtin's limit,
    and a set-up child by the guard listed above.
- **Linux.** Own process group, core dumps off, and SIGCHLD reset in case the parent ignores it.
- **Windows.** A kill-on-close job object, no console window, and output converted from the OEM
  code page to UTF-8.
- **Files.** A tool that writes files gets a private temporary directory: mode 0700 on Unix, a
  protected access list on Windows. The directory is removed afterwards.

**Which program runs** is decided by `procio::find_in_path`:

1. A program that ships with Windows runs from `System32` only. There are 13 such names, from
   `bcdedit` to `wsl`. Neither PATH nor the configuration file can redirect them.
2. Any other program is looked up in this order:
   - its `[tools]` entry in the configuration file;
   - the configuration file's `[search]` directories;
   - PATH. Only absolute PATH entries are searched, never the current directory.
3. The configuration file is used only if it is trusted:
   - **Owner:** the user running the tool, root, or (under `sudo`) the user who ran `sudo`.
   - **Writers:** nobody else may write to the file. On Unix this is checked with the mode bits. On
     Windows the access list is checked: only the user, Administrators, SYSTEM and TrustedInstaller
     may own or write it.
   - An untrusted file stops the run with exit 1, since ignoring it silently would hide a problem.

**In an elevated Windows run,** children are started without eleven .NET profiler and start-up hook
variables (`COR_ENABLE_PROFILING`, `CORECLR_PROFILER_PATH`, `DOTNET_STARTUP_HOOKS`, ...).
PowerShell's module path is reset to the system one. The reason: programs that are not elevated can
change the user environment that an elevated run inherits.

On Linux the children's environment isn't trimmed, for two reasons:

- `sudo` already resets the environment.
- Anything `LD_PRELOAD` names would already have loaded into the collector itself, before any child
  started.

**GPU-library work runs in self-children:** the same executable, started again with an internal
argument (see [Interfaces](#internal-contracts)).

- The collector links no GPU library. The child loads `libze_loader.so.1` or the OpenCL ICD loader
  at run time (`ze_loader.dll` or `OpenCL.dll` on Windows).
- Child deadlines: the Level Zero enumeration 15 s, the metrics check 20 s, the compile checks 30 s
  each, the OpenCL listing on Windows 15 s, and `--probe` 10 s.
- A driver call that never returns costs the child, not the run. The report names the call the
  child was in.
- What each child does to the GPU:

  | Child | Effect on the GPU |
  |---|---|
  | Enumeration | Queries only. |
  | Compile checks | Build a kernel without running it. |
  | Metrics check | Activates a metric group, opens a stream and a query pool, then deactivates them. |
  | `--probe` | The only one that submits work: a 4 KiB memory fill, then a second one on the copy engine when the GPU has one. |

## Hang safety

A GPU problem often comes with a hung driver, and a read from a hung driver can block forever.
The defences are layered:

![Layers of hang safety](architecture/hang-safety.svg)

Guard groups decide how far one hang spreads:

| Group | Holds |
|---|---|
| `device:<bdf>` | One GPU's live reads: sysfs, debugfs, PCI, and the `xpu-smi` per-device views. |
| `device:<bdf>:dumps` | The device coredumps and i915 error state. They are saved buffers with no GPU touch, so they are collected even when the GPU has stopped answering. |
| `device:<bdf>:pmt` | The platform telemetry and crash-log regions. They have a group of their own, but go through the driver, so the gate skips them on a failed GPU. |
| `device:<bdf>:nvm` | The `--nvm` flash copy. |
| `level-zero` | The Level Zero child checks and the OpenCL compile check. On Windows the OpenCL listing is in `usermode`. |
| `usermode` | `clinfo`, `vulkaninfo`, `vainfo` and the other user-mode tools. |
| `drm-clients` | The scan for processes that hold a GPU open, and the activity sample. |
| `user-files` | The user's home and working directory files. |
| `probe`, `igsc`, `bmc`, `tracefs`, the trace group | One group each. |
| `process:<pid>`, `attachment:<n>` | One group per `--pid` process and per `--attach` path. |
| `host` | Everything else. Shared. |

Two exceptions:

- A table child that times out in `host` does not open that group, because the host tools don't
  depend on each other.
- A builtin that times out never opens its group, because it runs under a guard of its own.

![GPU states](architecture/gpu-state.svg)

The GPU-state gate exists because reading a dead GPU is worse than not reading it:

- On a GPU whose GT no longer answers, an xe read that takes forcewake raises a kernel `WARN`, and
  an uncorrectable PCIe error. With `panic_on_warn=1`, that `WARN` panics the host.
- On a card whose firmware is not up, a platform telemetry read can take the card off the PCI bus.

So the gate fails closed:

- A state read that doesn't answer counts as evidence against the GPU.
- A state only ever gets worse. The worst first: another driver, `failed`, `without driver`,
  `wedged`, `ok`.
- With `/dev/kmsg`, the kernel log is followed during the run. When the log comes from
  `journalctl` instead, it is read once, and only the config space is re-checked.
- One failed GPU also stops the tools that open every GPU, even when `--device` named another one.

| State | Driver reads (sysfs, debugfs, GuC log, PMT, `drm-ras`, `--nvm`) | Tools that open every GPU (Level Zero, OpenCL, Vulkan, `xpu-smi`, fdinfo, `--probe`) |
|---|---|---|
| `ok`, `other driver` | read | run |
| `wedged` | read, unless `panic_on_warn=1` | run, unless `panic_on_warn=1` |
| `without driver` (the driver's probe failed) | skipped | run |
| `failed` | skipped | skipped |

What doesn't touch the GPU is always read: the link state, the BARs, `lspci`, the kernel log,
coredumps and packages. `--ignore-gpu-state` turns the gate off. The
[README](../README.md#hang-safety-and-signals) lists every limit.

## Security model

![Trust boundaries](architecture/security.svg)

The tool is often run as root, or from an elevated prompt, on a machine that other people use. It
reads interfaces that can disturb hardware, and its output is meant to be shared. That gives three
boundaries:

| Boundary | Threat | Controls |
|---|---|---|
| Privilege | A less-privileged local user gets their code run by a root or elevated collection. | No shell, and fixed argument vectors. PATH: absolute entries only. Windows' own tools run from `System32` only. The configuration file is checked for trust. Elevated Windows children get a trimmed environment. Temporary directories are private. |
| Privilege | Crafted input crashes the tool or makes it misbehave: a file name, tool output, or a bundle given to `diff`. | Parsers are bounded, strings are converted lossily, and nothing panics. Entry names are checked: no absolute paths, no `..`. The `diff` reader refuses encryption and methods other than stored and deflate, and caps the central directory at 64 MiB and each entry at 16 MiB. `--attach` copies only regular files, follows no links inside an attached directory (the path given on the command line is resolved), and opens no FIFOs or device nodes. |
| Host safety | Collecting makes things worse: a panic, a card off the bus, changed device state. | Read-only interfaces, with debugfs allow- and denylists. Closed request sets (`drm-ras`, `igsc`). The GPU-state gate. Time and size limits on every read and child. The archive is synced before risky sources. GPU work happens only with `--probe`, and system-wide tracing only with `--trace`, whose Ctrl+C handler stops the recording. |
| Privacy | The bundle discloses people, machines or secrets. | See [Privacy and redaction](#privacy-and-redaction). |

**Privileges**

- The tool never asks for more rights than it was started with: no `sudo` from inside, and no UAC
  prompt.
- A denied source is not an error. It is recorded with the access it needs, so the first run as a
  normal user is safe, and the report says what `sudo` would add.
- If a source is denied even to root, the report names the likely cause outside the tool (kernel
  lockdown, a container, or a security policy) instead of asking for more rights.

**Supply chain**

- Few crates, none with a C build. `Cargo.lock` is committed, and builds use `--locked`.
- `cargo vet`, `cargo deny` and `cargo audit` run in CI. A scheduled audit also runs every day.
- Release packages are built by CI from the tagged commit, with `SHA256SUMS`.

## Privacy and redaction

Redaction is on by default. It is a step of the pipeline, so every text entry goes through it;
sources don't have to opt in.

- **Rules** (`redact/rules.rs`): serial numbers and UUIDs, this machine's host names and domains,
  the user names, and IP and MAC addresses.
  - Each rule is one linear scan.
  - The manifest lists the active rules.
- **Names** come from local files and environment variables (on Windows also a `reg query`), never
  from DNS or a name service.
  - They are matched as whole words, ignoring case, longest first, and also inside home-directory
    paths and in `USER=` values.
  - Common account names (`root`, `system`, ...) are never replaced, so `root=LABEL=` and
    `Root Port` stay readable.
- **JSON** is redacted by key. Values under serial, UUID and host-name keys become tokens. Other
  strings get the text rules. Keys never change.

**Never collected, even with `--no-redact`:**

- monitor and battery serial numbers;
- environment variables outside an allowlist;
- repository URLs that carry credentials;
- a `--pid` process's command line and working directory;
- Windows crash dumps (they are listed, not copied).

**Removed in some places only:** the PCIe Device Serial Number. It is blanked from the raw config
dump in every case. In `lspci -vvv` output (as root) it is caught by the serial rule, so with
`--no-redact` it stays there.

**Shared as written:** the binary and opt-in data listed in the
[README](../README.md#privacy). That covers `--attach` binaries, management controller files, the
`--trace` recording, the `--nvm` image and device coredumps.

`results.txt` and `timeline.txt` are built from the redacted entries, so they can't bring back a
removed value. When the lookup of this machine's names times out, the manifest says
`identity: partial`.

## Output

| File | Role |
|---|---|
| `manifest.json` | Schema 1 (see [Interfaces](#external-interfaces-and-their-stability)). It records the tool's version and build, the OS, the profile, the devices and the active redaction rules. It also has one record per source: status, reason, gate, what was read or run, exit code, size and time. This is the file for scripts. |
| `results.txt` | The `result:` blocks of every entry that has one (the Level Zero, OpenCL, probe, display session and activity checks, and others), plus a line about the GPU states and the timeline. A reader sees which check failed before opening anything. |
| `timeline.txt` | GPU events from the logs, dumps and crash lists, in UTC, each pointing to its entry and line. `/dev/kmsg` stamps are corrected for suspend where possible, and marked `~` where not. |
| Everything else | Grouped by area: `system/`, `kernel/`, `devices/`, `dumps/`, `packages/`, `tools/`, `xpu-smi/` and `attachments/`. Linux also has `pci/` and `processes/`. |

Archive limits:

- Plain zip, without zip64: at most 65534 entries and 4 GiB. Going past either is an error, never a
  corrupt archive.
- `unzip -t` accepts every bundle.
- If the host goes down during a run, the `.partial` file keeps every entry written up to the last
  sync. `bsdtar -xf <output>.partial` extracts them.

**`diff`** compares the entries that decide how a GPU stack behaves:

- the kernel and its command line;
- the modules and their parameters;
- firmware and the GPU runtime;
- packages and the operating system;
- the GPU environment variables;
- the check results;
- the entries only one bundle has.

Entries are compared as `key: value` pairs, sets of lines or words, package lists, check results,
or directories of one-value files. Only the sections that differ are printed. The `diff` reader
takes plain zip: a zip64 archive is refused, and so is an entry that is encrypted, needs zip64 or
is compressed other than stored or deflated.

## Quality, build and release

- **Tests** need no GPU, no root and no particular distribution.
  - Unit tests sit next to each module. Builtins are tested on small fake sysfs trees and literal
    log lines.
  - End-to-end tests run the binary and read the archive with an independent zip reader.
  - Golden files pin the source tables (Linux in full, Windows by path) and the manifest keys.
  - `docs/use-cases.md` is generated from `tests/use_cases/map.rs`, and a test fails if they
    differ.
- **CI** runs on every pull request:
  - `cargo fmt`, and Clippy with warnings denied, for both the Linux and the Windows targets;
  - the tests, on Linux and on Windows;
  - the supply-chain checks;
  - coverage (Codecov), and SonarQube Cloud.
- **Releases** start from a version bump on `main`. CI builds:
  - `.deb` packages (Debian 12, Ubuntu 24.04 and 26.04);
  - `.rpm` packages (EL8, EL9);
  - the Arch package and AUR files;
  - a portable `.tar.gz` (glibc 2.28);
  - the Windows `.zip`;
  - `SHA256SUMS`.

  The crate is published to crates.io before the GitHub release is made, when the registry token
  is set. See [CONTRIBUTING.md](../CONTRIBUTING.md).

## Extending the tool

| To add | Change |
|---|---|
| A file or tool output | One row in the table for each OS (`sources/linux/mod.rs`, `sources/windows/mod.rs`): path, `Spec`, profile, gate and `why`. Add a group and a `touch` if the source goes through a GPU, and a group of its own if it could break one. Update `tests/golden/`. If `timeline.rs`, `diff.rs` or a script should read the new entry, they need its name. |
| Parsed or derived data | A `Builtin`, with the contract in [Interfaces](#internal-contracts): file reads through the `Reader` unless a single read needs more than 5 s, everything else bounded by itself, parsing as pure functions tested on literals. |
| A tool that ships with Windows | Also an entry in `WINDOWS_TOOLS` (`procio/mod.rs`), so it resolves to `System32`. A test fails when a Windows row runs a program that is neither on that list nor a known third-party tool. |
| GPU-runtime work | A child mode: a `CHILD_ARG` and a `child_main`, started from `main.rs`. Choose its line protocol and whether it may exit normally. Give it a deadline, and give its builtin that deadline plus a margin. Never load a GPU library in the collector. |
| A redaction rule | A scanner function, an entry in `ALL_RULES` (`redact/rules.rs`) with its manifest name and order, and a switch in `Rules` (`redact/context.rs`). Keep the ordering rule: no token may match a later rule. The manifest's `redaction` values change, so update the README too. |
| A bundle file to compare | An entry in `diff.rs`, saying how it is compared. |

## Known limits

- **Unkillable children.** A child in uninterruptible kernel sleep can't be killed. The collector
  stops waiting for it and goes on. After a backstop exit (124), a Linux child may still be running.
- **Windows job gap.** A Windows child that escapes its job, in the instant between spawn and
  assignment, can outlive the run.
- **Signals.** SIGTERM, SIGINT and SIGHUP end the run at once and leave `<output>.partial` behind.
  There is no signal handler, except while `--trace` records.
- **Third-party tools in elevated runs.** In an elevated run, third-party tools (`xpu-smi`,
  `sycl-ls`, `vulkaninfo`, ...) are still found on PATH. A directory on the system PATH that users
  can write to is a risk there. Under Linux `sudo`, `secure_path` usually covers this.
- **Pattern-based redaction.** An identifier no rule recognises can remain: a host name inside a
  longer word, or a private host in a repository URL. Review bundles before posting them publicly.
- **Large output directories.** The files `xpu-smi` writes into an output directory have a 64 MiB
  cap each, not the 1 MiB that applies to large sources in the smaller profiles. This covers the
  management controller files (`amc-*/`, four per card, so up to 256 MiB per card) and the crash
  and RAS logs.
- **Oversize trace copy.** The copy of an oversize trace has no size limit. It is made with a check
  followed by a copy, on every OS.
- **Publishing races.** On Windows, and on Unix filesystems without hard links, the archive is
  published with a check followed by a rename. On every OS the trace copy is a check followed by a
  copy. A file created in between either window can be replaced.

## Future work

Nothing in this section is implemented. These are directions under consideration, written down so
that adopters can comment.

### Use-case profiles

Today there are three nested size tiers (`minimal` ⊂ `default` ⊂ `full`) and opt-in flags on top
(`--nvm`, `--probe`, `--trace`, `--pid`, `--attach`, `--since`). `--samples` sits in between: it
defaults to 5, and `--minimal` forces it to 0.

The tiers say how much to collect, but not what for:

- A firmware engineer has to remember `--nvm`.
- A hang report wants the GuC log, which is in `full`, but not the rest of `full`.
- A bundle for a public tracker wants less than even `minimal` exposes.

![Proposed use-case profiles](architecture/profiles-future.svg)

The proposal is named presets, chosen with `--profile <name>`. The tier names stay valid.

- **A preset** is a base tier, the flags it implies, the use-case tags whose rows it adds, and the
  paths it leaves out.
- **Rows carry use-case tags**, taken from the map in `tests/use_cases/map.rs`.
  - That map already links each use case to the bundle files that record it: device and kernel
    driver, Level Zero, OpenCL, SYCL, metrics, media, 3D, display, telemetry, errors, hangs and
    virtualisation.
  - Moving the map into the crate would make it the single source for the presets, `--list` and
    `docs/use-cases.md`.
- **Example presets:**

  | Preset | Base | Adds | Notes |
  |---|---|---|---|
  | `firmware` (alias `oem`) | `default` | `--nvm`, `igsc` versions, PMT crash log and telemetry, management controller files, SMBIOS, BMC | Board and firmware bring-up. Expects root, and says so before the run. Larger bundles. |
  | `hang` | `default` | GuC log, device coredumps, tracefs buffers, a `--since` window, DRM clients and activity | Suggests `--trace`. `--probe` stays an explicit flag, because it submits work. |
  | `compute` | `minimal` | Level Zero, OpenCL and SYCL checks, runtime libraries, compiler, metrics | Leaves out the display and media rows. |
  | `share` | `minimal` | nothing | Leaves out the rows that name programs or repositories (coredump list, repositories), for public trackers. |

- **Lab presets:** a lab could define its own presets in the configuration file
  (`[profile.<name>]`: base, flags, paths to include and leave out), under the same trust check as
  the tool locations.
- **Invariants:**
  - A preset never turns redaction off.
  - A preset never bypasses the GPU-state gate or the access gates.
  - `--list --profile <name>` shows exactly what a preset will collect.
  - The manifest records the preset next to the tier, so each bundle says how it was made.

Open questions:

- Should a preset be able to imply `--probe`?
- How should presets combine with explicit flags: the union, or the last one wins?
- Should `share` also tighten redaction, for example by dropping the host names of package
  repositories?

### Cleaning up the dependencies

The import cycles are gone (see [Dependencies between the parts](#dependencies-between-the-parts)).
What is left is coupling by entry name:

- **Let sources describe their own timeline events.** Today `timeline.rs` parses Linux and Windows
  entries by name. Instead, each source could declare its events next to its row, so a renamed
  entry can't silently empty the timeline.
- **Add a golden test for the entry names** that `diff.rs` and `timeline.rs` depend on.

### Smaller items

- A tighter default cap for the management controller files.
- In elevated Windows runs, find third-party tools only in protected locations (Program Files, the
  system directory) or through the trusted configuration file, not on PATH.
- Pin the Windows source table in its golden file as fully as the Linux one: profile, gate and
  purpose. It holds the paths only.
