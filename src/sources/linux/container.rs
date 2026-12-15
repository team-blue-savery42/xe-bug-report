// SPDX-License-Identifier: MIT
//! `processes/<pid>/container.txt`: whether a process runs in another mount namespace and, if it
//! does, which operating system, GPU packages and GPU devices its root holds.
//!
//! A process in a container sees the libraries and device nodes of the image, not those of the
//! host, so the host's package list says nothing about what it loads. Everything is read from
//! `/proc/<pid>/root`, with the container's absolute links resolved against that root (see
//! [`super::rootfs`]); nothing runs inside the container. The command line and the working
//! directory are never read.
//!
//! The comparison is of mount namespaces: a process that was only `chroot`ed, in the same
//! namespace, is reported as the same as this tool.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use crate::bundle::source::{Produced, ReadOutcome, ReadResult, Reader};
use crate::units::Bytes;

use super::debugfs::{collected, read_head};
use super::packages::is_gpu_package;
use super::process::io_failure;
use super::rootfs::resolve_in_root;
use super::text::{parse_cap_eff, parse_os_release_value, parse_unsigned, trim};

/// Size cap of the dpkg status file of the container.
const DPKG_STATUS_MAX: Bytes = Bytes::mib(32);
/// Size cap of the small files read (`status`, `os-release`, `cap_last_cap`).
const SMALL_MAX: Bytes = Bytes::kib(64);
/// The most entries of one directory examined.
const MAX_DIR_ENTRIES: usize = 4096;
/// The most Python library directories (`python3.12`, ...) examined per prefix.
const MAX_PYTHON_DIRS: usize = 8;
/// The most lines listed in one section; the rest are counted.
const MAX_LISTED: usize = 256;

/// The Python distributions that matter for GPU work, as PEP 503 normalised names.
const PYTHON_ALLOWLIST: &[&str] = &[
    "torch",
    "intel-extension-for-pytorch",
    "vllm",
    "triton",
    "pytorch-triton-xpu",
    "oneccl-bind-pt",
    "dpctl",
    "openvino",
    "sglang",
    "transformers",
    "jax",
];

/// The installation prefixes that are always searched, in the container; each holds `lib/python3.N`.
const PYTHON_PREFIXES: &[&str] = &["/usr", "/usr/local"];
/// The directories whose subdirectories are searched as prefixes: `/opt/venv`, `/opt/conda`, and
/// the environments of conda.
const PYTHON_PREFIX_PARENTS: &[&str] = &["/opt", "/opt/conda/envs"];
/// The most prefixes examined under each of [`PYTHON_PREFIX_PARENTS`].
const MAX_PREFIX_DIRS: usize = 16;
/// The directory names that hold the distributions inside `python3.N`.
const PYTHON_PACKAGE_DIRS: &[&str] = &["site-packages", "dist-packages"];

/// The result of reading something in the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access<T> {
    Found(T),
    Absent,
    Denied,
    Failed(String),
}

impl<T> Access<T> {
    /// The words that stand for a value that could not be had; None when it was found or absent.
    fn problem(&self) -> Option<String> {
        match self {
            Self::Denied => Some("denied (needs root)".to_owned()),
            Self::Failed(e) => Some(format!("unreadable: {e}")),
            Self::Found(_) | Self::Absent => None,
        }
    }

    /// The access of an I/O error.
    fn of_error(e: &io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::Absent,
            io::ErrorKind::PermissionDenied => Self::Denied,
            _ => Self::Failed(e.to_string()),
        }
    }
}

/// One entry of a listed directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

/// The entries of a directory, sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// More than [`MAX_DIR_ENTRIES`] entries: the rest were not examined.
    pub truncated: bool,
}

/// What the root of a container holds.
#[derive(Debug, PartialEq, Eq)]
pub struct RootFacts {
    pub os_release: Access<String>,
    /// The GPU packages of the dpkg database as `(name, version)`.
    pub dpkg: Access<Vec<(String, String)>>,
    /// An rpm database exists, which is not read.
    pub rpm: bool,
    /// The GPU Python distributions as `(name, version, prefix)`.
    pub python: Vec<(String, String, String)>,
    /// Python directories that could not be listed, other than by being absent.
    pub python_errors: usize,
    /// Some Python directory listing hit a limit.
    pub python_truncated: bool,
    pub dev_dri: Access<Listing>,
}

/// Reads the container's file `path` through `reader`, after resolving its links in the container.
fn read_in_root(reader: &dyn Reader, root: &Path, path: &str, max: Bytes) -> Access<ReadResult> {
    let host_path = match resolve_in_root(root, path) {
        Ok(host_path) => host_path,
        Err(e) => return Access::of_error(&e),
    };
    let read = read_head(reader, &host_path, max);
    match read.outcome {
        ReadOutcome::Read => Access::Found(read),
        ReadOutcome::Missing => Access::Absent,
        ReadOutcome::Denied => Access::Denied,
        ReadOutcome::Failed => Access::Failed(read.error),
    }
}

/// The text of the first os-release file the container has: `/etc/os-release`, else
/// `/usr/lib/os-release`, as os-release(5) says.
fn os_release(reader: &dyn Reader, root: &Path) -> Access<String> {
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        match read_in_root(reader, root, path, SMALL_MAX) {
            Access::Found(read) => return Access::Found(String::from_utf8_lossy(&read.data).into_owned()),
            Access::Absent => {}
            Access::Denied => return Access::Denied,
            Access::Failed(e) => return Access::Failed(e),
        }
    }
    Access::Absent
}

/// The installed packages of a dpkg `status` file whose name is GPU-related, as `(name, version)`
/// in file order.
#[must_use]
pub fn parse_dpkg_status(text: &str) -> Vec<(String, String)> {
    text.split("\n\n")
        .filter_map(|stanza| {
            let field = |key: &str| stanza.lines().find_map(|line| line.strip_prefix(key)).map(trim);
            let name = field("Package: ")?;
            (field("Status: ")?.ends_with(" installed") && is_gpu_package(name))
                .then(|| (name.to_owned(), field("Version: ").unwrap_or_default().to_owned()))
        })
        .collect()
}

/// A package name as PEP 503 normalises it: lower case, with each run of `-`, `_` and `.` as one
/// `-`.
#[must_use]
pub fn normalize_python_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Whether `text` is a version number such as `3.10`: digits separated by single dots.
fn is_py_version(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// The `(name, version)` of a `<name>-<version>.dist-info` or `<name>-<version>[-pyN.N].egg-info`
/// directory name, as written there. Only an egg-info name loses a well-formed interpreter
/// suffix.
#[must_use]
pub fn parse_distribution_dir(dir_name: &str) -> Option<(String, String)> {
    let (stem, egg) = match dir_name.strip_suffix(".dist-info") {
        Some(stem) => (stem, false),
        None => (dir_name.strip_suffix(".egg-info")?, true),
    };
    let (name, version) = stem.split_once('-')?;
    let version = if egg {
        version
            .rsplit_once("-py")
            .filter(|(rest, py)| !rest.is_empty() && is_py_version(py))
            .map_or(version, |(rest, _)| rest)
    } else {
        version
    };
    (!name.is_empty() && !version.is_empty()).then(|| (name.to_owned(), version.to_owned()))
}

/// Whether a distribution name is on the GPU allowlist.
#[must_use]
pub fn is_gpu_python(name: &str) -> bool {
    let name = normalize_python_name(name);
    PYTHON_ALLOWLIST.iter().any(|allowed| *allowed == name)
}

/// The entries of the container's directory `path`, sorted; at most [`MAX_DIR_ENTRIES`] are
/// examined.
fn list_in_root(root: &Path, path: &str) -> Access<Listing> {
    let listed = resolve_in_root(root, path).and_then(fs::read_dir);
    let dir = match listed {
        Ok(dir) => dir,
        Err(e) => return Access::of_error(&e),
    };
    let mut entries: Vec<Entry> = dir
        .filter_map(Result::ok)
        .take(MAX_DIR_ENTRIES + 1)
        .map(|e| Entry {
            name: e.file_name().to_string_lossy().into_owned(),
            is_dir: e.file_type().is_ok_and(|t| t.is_dir()),
        })
        .collect();
    let truncated = entries.len() > MAX_DIR_ENTRIES;
    entries.truncate(MAX_DIR_ENTRIES);
    entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Access::Found(Listing { entries, truncated })
}

/// The GPU Python distributions found in a container and what limited the search.
#[derive(Debug, Default)]
struct PythonScan {
    found: Vec<(String, String, String)>,
    /// Directories that could not be listed, other than by being absent.
    errors: usize,
    /// Some listing hit a limit.
    truncated: bool,
}

impl PythonScan {
    /// Records how a listing went.
    fn note(&mut self, access: &Access<Listing>) {
        match access {
            Access::Found(listing) => self.truncated |= listing.truncated,
            Access::Absent => {}
            Access::Denied | Access::Failed(_) => self.errors += 1,
        }
    }
}

/// The prefix of the interpreter whose `/proc/<pid>/exe` link text is `exe`: `/opt/venv` for
/// `/opt/venv/bin/python3.12`.
#[must_use]
pub fn interpreter_prefix(exe: &str) -> Option<&str> {
    let (prefix, name) = exe.rsplit_once("/bin/")?;
    (name.starts_with("python3") && !prefix.contains("..")).then_some(prefix)
}

/// The prefixes searched for Python distributions: the fixed ones, the directories under
/// [`PYTHON_PREFIX_PARENTS`] and the prefix of the process's own interpreter, without repeats.
fn python_prefixes(root: &Path, scan: &mut PythonScan, interpreter: Option<&str>) -> Vec<String> {
    let mut prefixes: Vec<String> = PYTHON_PREFIXES.iter().map(|&p| p.to_owned()).collect();
    for parent in PYTHON_PREFIX_PARENTS {
        let listing = list_in_root(root, parent);
        scan.note(&listing);
        let Access::Found(listing) = listing else { continue };
        let mut dirs =
            listing.entries.into_iter().filter(|e| e.is_dir).map(|e| format!("{parent}/{}", e.name));
        prefixes.extend(dirs.by_ref().take(MAX_PREFIX_DIRS));
        scan.truncated |= dirs.next().is_some();
    }
    prefixes.extend(interpreter.map(str::to_owned));
    let mut seen = HashSet::new();
    prefixes.retain(|p| seen.insert(p.trim_end_matches('/').to_owned()));
    prefixes
}

/// The GPU Python distributions installed in the container, from the fixed prefixes, the ones under
/// `/opt` and the prefix of the interpreter of the process.
fn python_packages(root: &Path, interpreter: Option<&str>) -> PythonScan {
    let mut scan = PythonScan::default();
    for prefix in python_prefixes(root, &mut scan, interpreter) {
        let prefix = prefix.trim_end_matches('/');
        let lib = list_in_root(root, &format!("{prefix}/lib"));
        scan.note(&lib);
        let Access::Found(lib) = lib else { continue };
        let pythons: Vec<&Entry> =
            lib.entries.iter().filter(|e| e.is_dir && e.name.starts_with("python3")).collect();
        scan.truncated |= pythons.len() > MAX_PYTHON_DIRS;
        let shown = if prefix.is_empty() { "/" } else { prefix };
        for python in pythons.into_iter().take(MAX_PYTHON_DIRS) {
            for packages in PYTHON_PACKAGE_DIRS {
                let dir = list_in_root(root, &format!("{prefix}/lib/{}/{packages}", python.name));
                scan.note(&dir);
                if let Access::Found(dir) = dir {
                    scan.found.extend(
                        dir.entries
                            .iter()
                            .filter(|e| e.is_dir)
                            .filter_map(|e| parse_distribution_dir(&e.name))
                            .filter(|(name, _)| is_gpu_python(name))
                            .map(|(name, version)| (name, version, shown.to_owned())),
                    );
                }
            }
        }
    }
    scan.found.sort_unstable();
    scan.found.dedup();
    scan
}

/// What the root of the container holds, read through `reader` and the directory listings of
/// `root` (`/proc/<pid>/root`). `interpreter` is the prefix of the process's own Python.
pub fn root_facts(reader: &dyn Reader, root: &Path, interpreter: Option<&str>) -> RootFacts {
    let dpkg = match read_in_root(reader, root, "/var/lib/dpkg/status", DPKG_STATUS_MAX) {
        Access::Found(read) => Access::Found(parse_dpkg_status(&String::from_utf8_lossy(&read.data))),
        Access::Absent => Access::Absent,
        Access::Denied => Access::Denied,
        Access::Failed(e) => Access::Failed(e),
    };
    let python = python_packages(root, interpreter);
    RootFacts {
        os_release: os_release(reader, root),
        dpkg,
        rpm: ["/var/lib/rpm", "/usr/lib/sysimage/rpm"]
            .iter()
            .any(|path| resolve_in_root(root, path).is_ok_and(|p| p.is_dir())),
        python: python.found,
        python_errors: python.errors,
        python_truncated: python.truncated,
        dev_dri: list_in_root(root, "/dev/dri"),
    }
}

/// Whether `cap_eff` has every capability up to `cap_last_cap` set.
#[must_use]
pub fn has_all_capabilities(cap_eff: u64, cap_last_cap: u32) -> bool {
    let full = 1u64.checked_shl(cap_last_cap.saturating_add(1)).map_or(u64::MAX, |bit| bit - 1);
    cap_eff & full == full
}

/// Lists `items` one per line under `title`, at most [`MAX_LISTED`].
fn list_section(text: &mut String, title: &str, items: &[String]) {
    let _ = writeln!(text, "\n{title}:");
    for item in items.iter().take(MAX_LISTED) {
        let _ = writeln!(text, "{item}");
    }
    if items.len() > MAX_LISTED {
        let _ = writeln!(text, "({} more not listed)", items.len() - MAX_LISTED);
    }
    if items.is_empty() {
        text.push_str("(none)\n");
    }
}

/// `name version`, without the blank when the version is empty.
fn name_version((name, version): &(String, String)) -> String {
    format!("{name} {version}").trim_end().to_owned()
}

/// The text of the part of `container.txt` that describes the root of a container.
#[must_use]
pub fn render_root(facts: &RootFacts) -> String {
    let mut text = String::new();
    let (pretty, version_id) = match &facts.os_release {
        Access::Found(os) => (
            parse_os_release_value(os, "PRETTY_NAME").unwrap_or_else(|| "(not found)".to_owned()),
            parse_os_release_value(os, "VERSION_ID").unwrap_or_else(|| "(not found)".to_owned()),
        ),
        other => {
            let words = other.problem().unwrap_or_else(|| "(not found)".to_owned());
            (words.clone(), words)
        }
    };
    let _ = writeln!(text, "os pretty name: {pretty}");
    let _ = writeln!(text, "os version id: {version_id}");
    match &facts.dpkg {
        Access::Found(packages) => {
            let lines: Vec<String> = packages.iter().map(name_version).collect();
            list_section(&mut text, "GPU packages (dpkg)", &lines);
        }
        Access::Absent if facts.rpm => text.push_str("\nGPU packages: rpm database not read\n"),
        Access::Absent => text.push_str("\nGPU packages: no dpkg database found\n"),
        other => {
            let _ = writeln!(text, "\nGPU packages: {}", other.problem().unwrap_or_default());
        }
    }
    let python: Vec<String> = facts
        .python
        .iter()
        .map(|(name, version, prefix)| {
            let line = format!("{name} {version}");
            format!("{} ({prefix})", line.trim_end())
        })
        .collect();
    list_section(&mut text, "GPU Python packages", &python);
    if facts.python_errors > 0 {
        let _ = writeln!(text, "({} Python directories could not be listed)", facts.python_errors);
    }
    if facts.python_truncated {
        text.push_str("(Python directory listings truncated; some distributions may be missing)\n");
    }
    match &facts.dev_dri {
        Access::Found(listing) => {
            let names: Vec<String> = listing.entries.iter().map(|e| e.name.clone()).collect();
            list_section(&mut text, "/dev/dri in the container", &names);
            if listing.truncated {
                let _ = writeln!(text, "(listing truncated at {MAX_DIR_ENTRIES} entries)");
            }
        }
        Access::Absent => text.push_str("\n/dev/dri in the container: absent\n"),
        other => {
            let _ = writeln!(text, "\n/dev/dri in the container: {}", other.problem().unwrap_or_default());
        }
    }
    text
}

/// The capabilities line: `all capabilities` or the effective set.
fn capabilities_line(reader: &dyn Reader, root: &Path, proc_dir: &Path) -> Option<String> {
    let status = read_head(reader, &proc_dir.join("status"), SMALL_MAX);
    let cap_eff = parse_cap_eff(&String::from_utf8_lossy(&status.data))
        .filter(|_| status.outcome == ReadOutcome::Read)?;
    let last = read_head(reader, &root.join("proc/sys/kernel/cap_last_cap"), SMALL_MAX);
    let last =
        parse_unsigned(trim(&String::from_utf8_lossy(&last.data)), 10).and_then(|n| u32::try_from(n).ok());
    Some(match last {
        Some(last) if has_all_capabilities(cap_eff, last) => "capabilities: all capabilities".to_owned(),
        _ => format!("capabilities: CapEff {cap_eff:016x}"),
    })
}

/// The mount namespace link text of `ns_dir` (`/proc/<pid>/ns`).
fn mount_namespace(ns_dir: &Path) -> io::Result<String> {
    fs::read_link(ns_dir.join("mnt")).map(|target| target.to_string_lossy().into_owned())
}

/// `container.txt`: whether the process is in a mount namespace other than this tool's and, when it
/// is, what its root holds. `host` is the root directory of the host (`/`).
pub fn container_report(reader: &dyn Reader, host: &Path, proc_dir: &Path, rel_path: &str) -> Produced {
    let ns_dir = proc_dir.join("ns");
    let process_ns = match mount_namespace(&ns_dir) {
        Ok(ns) => ns,
        Err(e) => return io_failure(rel_path, &e),
    };
    let via = ns_dir.join("mnt").to_string_lossy().into_owned();
    let mut text = match mount_namespace(&host.join("proc/self/ns")) {
        Ok(own) if own == process_ns => {
            return collected(rel_path, format!("mount namespace: same as this tool ({process_ns})\n"), via);
        }
        Ok(own) => format!("mount namespace: differs from this tool (process {process_ns}, tool {own})\n"),
        Err(_) => format!("mount namespace: {process_ns} (this tool's could not be read)\n"),
    };
    if let Some(line) = capabilities_line(reader, host, proc_dir) {
        let _ = writeln!(text, "{line}");
    }
    let exe = fs::read_link(proc_dir.join("exe")).ok();
    let interpreter = exe.as_deref().and_then(Path::to_str).and_then(interpreter_prefix);
    text.push_str(&render_root(&root_facts(reader, &proc_dir.join("root"), interpreter)));
    collected(rel_path, text, via)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "container_tests.rs"]
mod tests;
