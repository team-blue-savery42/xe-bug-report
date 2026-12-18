// SPDX-License-Identifier: MIT
//! Memory placement and address translation settings of the host: NUMA nodes, huge pages and the
//! IOMMU. They decide which CPU memory a GPU reaches directly and whether it needs a translation.
//!
//! Every file is read through the [`Reader`]; directory listings use `std::fs` on the collector's
//! guarded thread, and every listing is bounded.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::bundle::source::{Produced, Reader};
use crate::units::Bytes;

use super::debugfs::collected;
use super::probes::{attribute_line, link_name, list_names, list_prefixed, read_text, read_value};

/// The NUMA node directory of sysfs.
pub const NODE_DIR: &str = "/sys/devices/system/node";
/// The memory management directory of sysfs.
pub const MM_DIR: &str = "/sys/kernel/mm";
/// The NUMA balancing switch.
pub const NUMA_BALANCING: &str = "/proc/sys/kernel/numa_balancing";
/// The kernel command line.
pub const CMDLINE: &str = "/proc/cmdline";

/// Most NUMA nodes listed.
const NODES_MAX: usize = 64;
/// Most huge page sizes listed per scope.
const HUGE_SIZES_MAX: usize = 8;
/// Most IOMMU units listed.
const UNITS_MAX: usize = 64;
/// Most IOMMU groups counted by type.
const GROUPS_MAX: usize = 4096;
/// Size cap of the kernel command line.
const CMDLINE_MAX: Bytes = Bytes::kib(8);
/// Size cap of one node's meminfo.
const NODE_MEMINFO_MAX: Bytes = Bytes::kib(8);

/// The command line words that configure the IOMMU.
const IOMMU_WORDS: &[&str] = &["intel_iommu=", "amd_iommu=", "iommu=", "iommu.passthrough=", "iommu.strict="];

/// The huge page counters of one size below a NUMA node.
const NODE_COUNTERS: &[&str] = &["nr_hugepages", "free_hugepages", "surplus_hugepages"];
/// The huge page counters of one size for the whole system.
const SYSTEM_COUNTERS: &[&str] = &["nr_hugepages", "free_hugepages", "resv_hugepages", "surplus_hugepages"];

/// A GPU the report names: its directory name in the bundle and its sysfs directory.
pub struct GpuPlace {
    pub dir_name: String,
    pub os_path: PathBuf,
}

/// The directories the NUMA report reads, so tests can point them at a fixture.
pub struct NumaRoots<'a> {
    pub nodes: &'a Path,
    pub mm: &'a Path,
    pub balancing: &'a Path,
}

/// The files the IOMMU report reads, so tests can point them at a fixture.
pub struct IommuRoots<'a> {
    pub units: &'a Path,
    pub groups: &'a Path,
    pub cmdline: &'a Path,
}

/// The names below `dir` of the form `<prefix><digits><suffix>`, at most `max`.
fn numbered(dir: &Path, prefix: &str, suffix: &str, max: usize) -> Vec<String> {
    list_prefixed(dir, prefix)
        .into_iter()
        .filter(|name| {
            name.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(suffix))
                .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        })
        .take(max)
        .collect()
}

/// One `hugepages-<size>kB: name=value ...` line per size below `dir/hugepages`.
fn hugepage_lines(reader: &dyn Reader, dir: &Path, counters: &[&str], indent: &str) -> String {
    let mut text = String::new();
    let root = dir.join("hugepages");
    for size in numbered(&root, "hugepages-", "kB", HUGE_SIZES_MAX) {
        let values: Vec<String> = counters
            .iter()
            .map(|name| {
                let value =
                    read_value(reader, &root.join(&size).join(name)).unwrap_or_else(|| "?".to_owned());
                format!("{}={value}", name.trim_end_matches("_hugepages"))
            })
            .collect();
        let _ = writeln!(text, "{indent}{size}: {}", values.join(" "));
    }
    text
}

/// NUMA nodes, huge pages, transparent huge pages and the NUMA placement of each GPU.
pub fn numa_report(
    reader: &dyn Reader,
    roots: &NumaRoots,
    gpus: &[GpuPlace],
    rel_path: &str,
) -> Vec<Produced> {
    let mut text = String::new();
    let nodes = numbered(roots.nodes, "node", "", NODES_MAX);
    if nodes.is_empty() {
        text.push_str("nodes: (none)\n");
    }
    for node in &nodes {
        let dir = roots.nodes.join(node);
        let _ = writeln!(text, "{node}:");
        for name in ["cpulist", "distance"] {
            let _ = writeln!(text, "  {}", attribute_line(reader, name, &dir.join(name)));
        }
        // A node's meminfo lines read `Node 0 MemTotal:  1234 kB`.
        let meminfo = read_text(reader, &dir.join("meminfo"), NODE_MEMINFO_MAX).unwrap_or_default();
        for key in ["MemTotal:", "MemFree:"] {
            let found = meminfo
                .lines()
                .map(|line| line.split_whitespace().skip(2).collect::<Vec<_>>())
                .find(|w| w.first() == Some(&key));
            if let Some(words) = found {
                let _ = writeln!(text, "  {}", words.join(" "));
            }
        }
        let huge = hugepage_lines(reader, &dir, NODE_COUNTERS, "    ");
        if !huge.is_empty() {
            text.push_str("  huge pages:\n");
            text.push_str(&huge);
        }
    }
    let _ = writeln!(text, "{}", attribute_line(reader, "numa_balancing", roots.balancing));
    let huge = hugepage_lines(reader, roots.mm, SYSTEM_COUNTERS, "  ");
    if huge.is_empty() {
        text.push_str("huge pages: (none)\n");
    } else {
        text.push_str("huge pages:\n");
        text.push_str(&huge);
    }
    let thp = roots.mm.join("transparent_hugepage");
    for name in ["enabled", "defrag"] {
        let label = format!("transparent_hugepage {name}");
        let _ = writeln!(text, "{}", attribute_line(reader, &label, &thp.join(name)));
    }
    for gpu in gpus {
        for name in ["numa_node", "local_cpulist"] {
            let label = format!("{} {name}", gpu.dir_name);
            let _ = writeln!(text, "{}", attribute_line(reader, &label, &gpu.os_path.join(name)));
        }
    }
    vec![collected(rel_path, text, "")]
}

/// The IOMMU units and their drivers, the command line words that set the IOMMU mode, the groups by
/// type and a pointer to each GPU's own IOMMU report.
pub fn iommu_report(
    reader: &dyn Reader,
    roots: &IommuRoots,
    gpu_dirs: &[String],
    rel_path: &str,
) -> Vec<Produced> {
    let mut text = String::new();
    let units: Vec<String> = list_names(roots.units).into_iter().take(UNITS_MAX).collect();
    if units.is_empty() {
        text.push_str("units: (none)\n");
    }
    for unit in &units {
        let driver =
            link_name(&roots.units.join(unit).join("device/driver")).unwrap_or_else(|| "(none)".to_owned());
        let _ = writeln!(text, "unit {unit}: driver {driver}");
    }
    let cmdline = read_text(reader, roots.cmdline, CMDLINE_MAX).unwrap_or_default();
    let words: Vec<&str> = cmdline
        .split_whitespace()
        .filter(|word| IOMMU_WORDS.iter().any(|key| word.starts_with(key)))
        .collect();
    let _ =
        writeln!(text, "cmdline: {}", if words.is_empty() { "(none)".to_owned() } else { words.join(" ") });
    let groups = list_names(roots.groups);
    let mut by_type: Vec<(String, usize)> = Vec::new();
    for group in groups.iter().take(GROUPS_MAX) {
        let kind = read_value(reader, &roots.groups.join(group).join("type"))
            .unwrap_or_else(|| "unknown".to_owned());
        match by_type.iter_mut().find(|(name, _)| *name == kind) {
            Some((_, count)) => *count += 1,
            None => by_type.push((kind, 1)),
        }
    }
    by_type.sort();
    let _ = write!(text, "groups: {}", groups.len());
    if groups.len() > GROUPS_MAX {
        let _ = write!(text, " (types counted for the first {GROUPS_MAX})");
    }
    for (kind, count) in &by_type {
        let _ = write!(text, ", {kind} {count}");
    }
    text.push('\n');
    for dir in gpu_dirs {
        let _ = writeln!(text, "{dir}: see devices/{dir}/iommu.txt");
    }
    vec![collected(rel_path, text, "")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "numa_tests.rs"]
mod tests;
