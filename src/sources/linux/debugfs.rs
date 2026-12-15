// SPDX-License-Identifier: MIT
//! The allowlisted debugfs files of a device, the device coredumps and the helpers they share.
//!
//! debugfs is read-only here: only the patterns of [`debugfs_patterns`] are expanded, names on the
//! denylist (anything that can change device state when opened) are skipped at every level, and
//! symlinks are never entered. File contents come through the [`Reader`], so a wedged driver costs
//! one source, not the run.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::bundle::source::{Gate, Keep, Produced, ReadOutcome, ReadResult, Reader, Status};
use crate::pci::PciAddress;
use crate::sys::unix::Clocks;
use crate::units::Bytes;

use super::devcd_index::{Present, created_stamps, index_text, snapshot_time};
use super::kmsg::{KmsgRead, KmsgStatus};

/// Names that can change device state when read, or are otherwise unsafe to open.
const DEBUGFS_DENY_EXACT: &[&str] = &["forcewake_all", "wedged_mode"];
/// Name patterns on the debugfs denylist. `*force*` rather than `force_*` so that a name such as
/// `i915_dp_force_link_rate` is caught; `*dmesg*` and `*lfd*` are the GuC log variants that write
/// into the kernel log or stream the log through a different path.
const DEBUGFS_DENY_GLOBS: &[&str] = &["*force*", "fail_*", "*reset*", "*inject*", "*dmesg*", "*lfd*"];

/// The root of the DRM debugfs directories.
pub const DEBUGFS_DRI: &str = "/sys/kernel/debug/dri";
/// The device coredump class directory.
pub const DEVCOREDUMP_CLASS_DIR: &str = "/sys/class/devcoredump";

/// Size cap of one debugfs file.
const DEBUGFS_FILE_MAX: Bytes = Bytes::mib(1);
/// Size cap of the GuC log.
const GUC_LOG_MAX: Bytes = Bytes::mib(4);
/// Size cap of one device coredump, and of the dumps source.
pub const DEVCOREDUMP_MAX: Bytes = Bytes::mib(32);
/// Size cap of a small attribute file.
pub const PROBE_MAX: Bytes = Bytes::kib(4);

/// The reason text of a denied source: `needs <gate>`.
pub fn needs_text(gate: Gate) -> String {
    format!("needs {}", gate.describe())
}

/// A successfully produced artifact.
pub fn collected(rel_path: impl Into<String>, data: impl Into<Vec<u8>>, via: impl Into<String>) -> Produced {
    Produced {
        rel_path: rel_path.into(),
        status: Status::Collected,
        data: data.into(),
        reason: String::new(),
        via: via.into(),
    }
}

/// An artifact that was not collected; `reason` starts with `needs ` when a privilege is missing.
pub fn skipped(rel_path: impl Into<String>, reason: impl Into<String>) -> Produced {
    Produced {
        rel_path: rel_path.into(),
        status: Status::Skipped,
        data: Vec::new(),
        reason: reason.into(),
        via: String::new(),
    }
}

/// Reads the start of a file through the collector's bounded reader.
pub fn read_head(reader: &dyn Reader, path: &Path, cap: Bytes) -> ReadResult {
    reader.read(path, cap, Keep::Head)
}

/// Maps a bounded read to the artifact it yields: Collected or Truncated (size cap) for data,
/// Skipped (`needs root`) for a denial or for ENODEV (a driver file for hardware the device does
/// not have), Failed for any other error; None when the file is absent.
pub fn from_read(rel_path: String, read: ReadResult) -> Option<Produced> {
    match read.outcome {
        ReadOutcome::Read => {
            let mut out = collected(rel_path, read.data, "");
            if read.truncated {
                out.status = Status::Truncated;
                out.reason = "larger than the size cap".to_owned();
            }
            Some(out)
        }
        ReadOutcome::Denied => Some(skipped(rel_path, needs_text(Gate::Root))),
        ReadOutcome::Missing => None,
        // The driver has the file but not the hardware it describes; nothing failed.
        ReadOutcome::Failed if read.os_error == Some(crate::sys::unix::ENODEV) => {
            Some(skipped(rel_path, "not supported by this device (ENODEV)"))
        }
        ReadOutcome::Failed => {
            let mut out = skipped(rel_path, read.error);
            out.status = Status::Failed;
            Some(out)
        }
    }
}

/// `*` matches any run of characters (including none) within one name; nothing else is special.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut p, mut t) = (0, 0);
    let mut star: Option<usize> = None;
    let mut resume = 0;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            p += 1;
            resume = t;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some(s) = star {
            p = s + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Whether a debugfs name can change device state when read or is otherwise unsafe to open:
/// `forcewake_all`, `wedged_mode`, `*force*`, `fail_*`, `*reset*`, `*inject*`, `*dmesg*`, `*lfd*`.
pub fn is_denied_debugfs_name(name: &str) -> bool {
    DEBUGFS_DENY_EXACT.contains(&name) || DEBUGFS_DENY_GLOBS.iter().any(|g| glob_match(g, name))
}

/// Files in the device directory itself: driver identity, SR-IOV and fault information, the
/// memory manager dumps, and the display state (which exists when the driver was built with
/// display support). Each name is exact; a name the driver does not have is skipped silently.
const DEVICE_FILES: &[&str] = &[
    "name",
    "info",
    "sriov_info",
    "pagefault_info",
    "vram_bad_pages",
    "gtt_mm",
    "stolen_mm",
    "i915_display_info",
    "i915_dmc_info",
    "i915_cdclk_info",
    "i915_power_domain_info",
    "i915_psr_status",
    "i915_edp_psr_status",
    "i915_psr_sink_status",
    "i915_fbc_status",
    "i915_drrs_status",
    "i915_sagv_status",
    "i915_ipc_status",
    "i915_lpsp_status",
    "i915_sr_status",
    "i915_shared_dplls_info",
    "i915_dp_mst_info",
    "i915_ddb_info",
    "i915_edp_lobf_info",
    "intel_display_caps",
    "i915_vbt",
];
/// Files of one tile directory.
const TILE_FILES: &[&str] = &["vram_mm", "ggtt", "sa_info"];
/// Files of one GT directory.
const GT_FILES: &[&str] = &[
    "hw_engines",
    "topology",
    "steering",
    "pat_sw_config",
    "register-save-restore",
    "workarounds",
    "tunings",
    "hwconfig",
    "abi_versions",
    "self_config",
    "stats",
    "powergate_info",
];
/// Files of the microcontroller directory of one GT (`uc/`).
const UC_FILES: &[&str] = &["guc_info", "huc_info", "gsc_info", "guc_pc"];

/// The debugfs files to read, relative to the device's `dri` directory; `*` matches within one
/// component. The GT files are looked for in `gt*/` and in `tile*/gt*/`, because the driver has
/// used both layouts; an absent one is skipped. The GuC log is not here: see
/// [`guc_log_patterns`].
pub fn debugfs_patterns() -> Vec<String> {
    let mut patterns: Vec<String> = DEVICE_FILES.iter().map(|n| (*n).to_owned()).collect();
    patterns.extend(TILE_FILES.iter().map(|n| format!("tile*/{n}")));
    for gt in ["gt*", "tile*/gt*"] {
        patterns.extend(GT_FILES.iter().map(|n| format!("{gt}/{n}")));
        patterns.extend(UC_FILES.iter().map(|n| format!("{gt}/uc/{n}")));
    }
    patterns
}

/// The GuC log of each GT, in both layouts. At up to [`GUC_LOG_MAX`] per GT it is the largest
/// debugfs file, so it is a source of its own in the `full` profile.
#[must_use]
pub fn guc_log_patterns() -> Vec<String> {
    vec!["gt*/uc/guc_log".to_owned(), "tile*/gt*/uc/guc_log".to_owned()]
}

/// The entries of `dir` that one pattern component selects, sorted. Denied names are never
/// returned, whether the component is a literal or a glob.
pub fn expand_component(dir: &Path, component: &str) -> Vec<String> {
    if is_denied_debugfs_name(component) {
        return Vec::new();
    }
    if !component.contains('*') {
        return if dir.join(component).exists() { vec![component.to_owned()] } else { Vec::new() };
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| glob_match(component, name) && !is_denied_debugfs_name(name))
        .collect();
    names.sort();
    names
}

/// Collects the regular files below `base` that match a `/`-separated path pattern, as paths
/// relative to `base`, appended to `files` in pattern order. Symlinks are never returned or
/// entered and denied names are skipped at every level.
pub fn expand_pattern(base: &Path, rel_dir: &Path, pattern: &str, files: &mut Vec<PathBuf>) {
    let (component, rest) = match pattern.split_once('/') {
        Some((component, rest)) => (component, Some(rest)),
        None => (pattern, None),
    };
    for name in expand_component(&base.join(rel_dir), component) {
        let rel = rel_dir.join(&name);
        match rest {
            None => {
                if fs::symlink_metadata(base.join(&rel)).is_ok_and(|m| m.file_type().is_file()) {
                    files.push(rel);
                }
            }
            Some(rest) => {
                // A symlinked directory is not entered.
                if fs::symlink_metadata(base.join(&rel)).is_ok_and(|m| m.file_type().is_dir()) {
                    expand_pattern(base, &rel, rest, files);
                }
            }
        }
    }
}

/// The debugfs directory of a device, or why it could not be found.
#[derive(Debug)]
pub enum DebugfsLookup {
    /// `/sys/kernel/debug/dri` cannot be listed.
    Error(std::io::Error),
    /// The listing worked but no directory belongs to the device.
    NotFound,
    /// The device's directory.
    Found(PathBuf),
}

/// Finds a device's directory below `dri_root`: an entry named after the device address, else the
/// entry whose `name` file mentions `dev=<address>`.
pub fn find_debugfs_dir(reader: &dyn Reader, dri_root: &Path, bdf: &PciAddress) -> DebugfsLookup {
    let entries = match fs::read_dir(dri_root) {
        Ok(entries) => entries,
        Err(e) => return DebugfsLookup::Error(e),
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    let text = bdf.to_string();
    if let Some(exact) = paths.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == text)) {
        return DebugfsLookup::Found(exact.clone());
    }
    let needle = format!("dev={text}");
    for entry in &paths {
        let name = read_head(reader, &entry.join("name"), PROBE_MAX);
        if name.outcome == ReadOutcome::Read && String::from_utf8_lossy(&name.data).contains(&needle) {
            return DebugfsLookup::Found(entry.clone());
        }
    }
    DebugfsLookup::NotFound
}

/// The allowlisted debugfs files of one device ([`debugfs_patterns`]): one artifact per file named
/// by its path below `rel_dir` (Collected, Truncated, Skipped `needs root`, or Failed), or a single
/// Skipped artifact named `rel_dir` when debugfs is not mounted, not readable, has no directory for
/// the device or none of the listed files exists.
pub fn debugfs_builtin(
    reader: &dyn Reader,
    dri_root: &Path,
    rel_dir: &str,
    bdf: &PciAddress,
) -> Vec<Produced> {
    let files = DebugfsFiles {
        patterns: debugfs_patterns(),
        cap: DEBUGFS_FILE_MAX,
        none_reason: "none of the listed debugfs files exists for this driver",
    };
    read_debugfs_files(reader, dri_root, rel_dir, bdf, &files)
}

/// The GuC log of each GT of one device ([`guc_log_patterns`]), like [`debugfs_builtin`].
pub fn guc_log_builtin(
    reader: &dyn Reader,
    dri_root: &Path,
    rel_dir: &str,
    bdf: &PciAddress,
) -> Vec<Produced> {
    let files = DebugfsFiles {
        patterns: guc_log_patterns(),
        cap: GUC_LOG_MAX,
        none_reason: "the driver has no GuC log in debugfs",
    };
    read_debugfs_files(reader, dri_root, rel_dir, bdf, &files)
}

/// A set of debugfs files to read: the patterns, the size cap of each file and the reason when
/// none of them exists.
struct DebugfsFiles {
    patterns: Vec<String>,
    cap: Bytes,
    none_reason: &'static str,
}

/// The files of `files` below the device's debugfs directory, as artifacts named by their path
/// below `rel_dir`.
fn read_debugfs_files(
    reader: &dyn Reader,
    dri_root: &Path,
    rel_dir: &str,
    bdf: &PciAddress,
    files: &DebugfsFiles,
) -> Vec<Produced> {
    let dir = match find_debugfs_dir(reader, dri_root, bdf) {
        DebugfsLookup::Error(e) => {
            let denied = e.kind() == std::io::ErrorKind::PermissionDenied;
            let reason = if denied { needs_text(Gate::Root) } else { "debugfs is not mounted".to_owned() };
            return vec![skipped(rel_dir, reason)];
        }
        DebugfsLookup::NotFound => return vec![skipped(rel_dir, "no debugfs directory for this device")],
        DebugfsLookup::Found(dir) => dir,
    };
    let mut out = Vec::new();
    for pattern in &files.patterns {
        let mut found = Vec::new();
        expand_pattern(&dir, Path::new(""), pattern, &mut found);
        for rel in found {
            let name = format!("{rel_dir}{}", rel.to_string_lossy());
            if let Some(produced) = from_read(name, read_head(reader, &dir.join(&rel), files.cap)) {
                out.push(produced);
            }
        }
    }
    if out.is_empty() {
        return vec![skipped(rel_dir, files.none_reason)];
    }
    out
}

/// What the coredump index needs besides the class directory.
pub struct IndexInputs<'a> {
    /// The device is bound to `xe`, the driver whose "created" line the index reads.
    pub xe_bound: bool,
    /// The kernel log, read on first use and shared by the devices.
    pub kmsg: &'a dyn Fn() -> Arc<KmsgRead>,
    /// The clocks, taken when the index is written.
    pub clocks: &'a dyn Fn() -> Clocks,
}

/// Whether the driver bound to the device at `device_dir` is `xe`.
#[must_use]
pub fn bound_to_xe(device_dir: &Path) -> bool {
    fs::read_link(device_dir.join("driver")).is_ok_and(|d| d.file_name().is_some_and(|n| n == "xe"))
}

/// The device coredumps the kernel holds for one device: one artifact per dump of `class_dir`
/// whose `failing_device` is `bdf`, named `devcoredump-N.txt` under `dir_rel` (ends in `/`), and
/// `devcoredump-index.txt` listing them with the ones this boot's kernel log says were created and
/// are not present (see [`super::devcd_index`]). Empty when there is neither.
pub fn devcoredump_builtin(
    reader: &dyn Reader,
    class_dir: &Path,
    dir_rel: &str,
    bdf: &PciAddress,
    index: &IndexInputs,
) -> Vec<Produced> {
    let Ok(entries) = fs::read_dir(class_dir) else {
        return Vec::new();
    };
    // devcd<N> counts up for the life of the module, so the numeric order is the creation order.
    let mut dumps: Vec<(u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let number = e.file_name().to_string_lossy().strip_prefix("devcd")?.parse().ok()?;
            Some((number, e.path()))
        })
        .collect();
    dumps.sort_unstable();
    let mut out = Vec::new();
    let mut present = Vec::new();
    for (_, dump) in dumps {
        let Ok(failing) = fs::canonicalize(dump.join("failing_device")) else {
            continue;
        };
        let owner = failing.file_name().and_then(|n| PciAddress::parse(&n.to_string_lossy()));
        if owner != Some(*bdf) {
            continue;
        }
        let rel_path = format!("{dir_rel}devcoredump-{}.txt", present.len());
        let read = read_head(reader, &dump.join("data"), DEVCOREDUMP_MAX);
        let readable = read.outcome == ReadOutcome::Read;
        present.push(Present {
            name: dump.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            size: readable.then_some(read.data.len() as u64),
            truncated: read.truncated,
            snapshot: if readable { snapshot_time(&read.data) } else { None },
        });
        out.extend(from_read(rel_path, read));
    }
    // A device that is not on xe and holds no dump has nothing to look up in the log.
    if present.is_empty() && !index.xe_bound {
        return out;
    }
    let log = (index.kmsg)();
    let created = (log.status == KmsgStatus::Read).then(|| created_stamps(&log.text, bdf));
    if present.is_empty() && created.as_ref().is_none_or(Vec::is_empty) {
        return out;
    }
    let disabled = read_head(reader, &class_dir.join("disabled"), PROBE_MAX).data.trim_ascii() == b"1";
    // After the log read: a line logged since the clocks were taken would get no time.
    let clocks = (index.clocks)();
    let text = index_text(&present, created.as_deref(), &clocks, disabled);
    out.push(collected(format!("{dir_rel}devcoredump-index.txt"), text, ""));
    out
}

/// What i915 writes to `card*/error` while it holds no error state.
const I915_NO_ERROR_STATE: &[u8] = b"No error state collected";

/// The i915 GPU error state of the device (`<device>/drm/card*/error`).
///
/// It is i915's counterpart of a device coredump: the engine, ring and request state the driver
/// saved at the first hang since it was last cleared. Reading it does not clear it (writing does).
/// Named `i915-error-state.txt` under `dir_rel`; nothing when the device has no such file or the
/// driver holds no error state.
pub fn i915_error_state(reader: &dyn Reader, device_dir: &Path, dir_rel: &str) -> Vec<Produced> {
    let Ok(entries) = fs::read_dir(device_dir.join("drm")) else {
        return Vec::new();
    };
    let is_card = |name: &str| {
        name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut cards: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| is_card(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path().join("error"))
        .collect();
    cards.sort_unstable();
    cards
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let read = read_head(reader, path, DEVCOREDUMP_MAX);
            if read.outcome == ReadOutcome::Read && read.data.starts_with(I915_NO_ERROR_STATE) {
                return None;
            }
            let rel_path = match index {
                0 => format!("{dir_rel}i915-error-state.txt"),
                _ => format!("{dir_rel}i915-error-state-{index}.txt"),
            };
            from_read(rel_path, read)
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "debugfs_tests.rs"]
mod tests;
