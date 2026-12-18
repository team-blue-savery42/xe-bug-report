// SPDX-License-Identifier: MIT
//! The GPU's flash image, as the kernel exposes it through MTD (`--nvm`).
//!
//! The driver (xe or i915) registers an auxiliary device `<driver>.nvm.<id>` below the GPU, and the
//! `mtd_intel_dg` module turns it into MTD devices: one for the whole flash, with a nested MTD
//! device per partition. The read-only nodes `/dev/mtd<N>ro` are copied as they are, without
//! decoding them, and the copy is described by name, size and SHA-256. Nothing is written.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::bundle::source::{Keep, Produced, ReadResult, Reader, Status};
use crate::procio::read_file_bounded;
use crate::sha256::sha256_hex;
use crate::units::Bytes;

use super::debugfs::{PROBE_MAX, collected, from_read, read_head, skipped};

/// The directory of the MTD device nodes.
pub const DEV_DIR: &str = "/dev";
/// Size cap of one copied partition.
pub const NVM_PART_MAX: Bytes = Bytes::mib(64);
/// Size cap of everything copied for one device.
pub const NVM_TOTAL_MAX: Bytes = Bytes(NVM_PART_MAX.get() * 2);
/// Time after which no further partition is started. The row's timeout ([`TIMEOUT`]) leaves room
/// for the one under way, which is at most 64 MiB, about 32 s at the 2 MB/s measured.
pub const START_LIMIT: Duration = Duration::from_secs(150);
/// Time the row gets: 128 MiB at about 2 MB/s is about 64 s, so this is generous, and the listing
/// and the partitions already read are returned by [`START_LIMIT`] before it.
pub const TIMEOUT: Duration = Duration::from_secs(180);
/// Most directory entries looked at when listing a device directory.
const MAX_ENTRIES: usize = 256;
/// Most auxiliary devices looked at below one GPU.
const MAX_AUX: usize = 8;
/// Most MTD devices looked at in one directory.
const MAX_MTD: usize = 32;
/// Longest part of an entry name made from a partition name.
const LABEL_MAX: usize = 48;
/// The entry name of a flash that has no partitions.
const WHOLE_FLASH: &str = "flash";
/// Why a device has nothing to copy.
const NONE_FOUND: &str = "the kernel exposes no flash device (MTD) for this GPU";

/// Whether a directory name is `<driver>.nvm.<id>`: a driver name, `.nvm.` and decimal digits.
#[must_use]
pub fn is_nvm_aux_name(name: &str) -> bool {
    name.split_once(".nvm.").is_some_and(|(driver, id)| {
        !driver.is_empty()
            && driver.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
    })
}

/// The number of an `mtd<N>` directory name; the read-only `mtd<N>ro` entries do not qualify.
fn mtd_number(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("mtd")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The MTD devices directly below `dir` (`mtd<N>` directories with a `name` attribute), by number,
/// at most [`MAX_MTD`].
///
/// The whole-flash directory of an xe card also holds an `mtd<N>` directory of its own number
/// without MTD attributes; it is not a partition.
fn mtd_children(dir: &Path) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u32, PathBuf)> = entries
        .filter_map(Result::ok)
        .take(MAX_ENTRIES)
        .filter_map(|entry| Some((mtd_number(&entry.file_name().to_string_lossy())?, entry.path())))
        .filter(|(_, path)| path.join("name").is_file())
        .collect();
    found.sort();
    found.truncate(MAX_MTD);
    found
}

/// One MTD device to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    number: u32,
    dir: PathBuf,
    /// The auxiliary device's name, which prefixes the partition names.
    aux: String,
    /// The device is a whole flash, not a partition of one.
    whole: bool,
}

/// The MTD devices below the GPU at `os_path`: every partition, or the whole device when it has none.
fn targets(os_path: &Path) -> Vec<Target> {
    let Ok(entries) = fs::read_dir(os_path) else {
        return Vec::new();
    };
    let mut aux: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .take(MAX_ENTRIES)
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .filter(|(name, path)| is_nvm_aux_name(name) && path.join("mtd").is_dir())
        .collect();
    aux.sort();
    aux.truncate(MAX_AUX);
    let mut out = Vec::new();
    for (aux_name, path) in aux {
        for (number, dir) in mtd_children(&path.join("mtd")) {
            let parts = mtd_children(&dir);
            if parts.is_empty() {
                out.push(Target { number, dir, aux: aux_name.clone(), whole: true });
            }
            out.extend(parts.into_iter().map(|(number, dir)| Target {
                number,
                dir,
                aux: aux_name.clone(),
                whole: false,
            }));
        }
    }
    out
}

/// A name usable in an entry name: letters, digits, '-', '_' and '.'; anything else becomes '_'.
fn sanitized(name: &str) -> String {
    name.chars()
        .take(LABEL_MAX)
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect()
}

/// The part of a bundle entry name that says which flash region this is: the partition's name
/// without the auxiliary device's name, or `flash` for a whole device.
fn label(target: &Target, name: &str) -> String {
    if target.whole {
        return WHOLE_FLASH.to_owned();
    }
    let short = name.strip_prefix(&format!("{}.", target.aux)).unwrap_or(name);
    let clean = sanitized(short.trim());
    if clean.is_empty() { format!("mtd{}", target.number) } else { clean }
}

/// A one-line attribute of an MTD device, trimmed; empty when unreadable.
fn attribute(reader: &dyn Reader, dir: &Path, key: &str) -> String {
    String::from_utf8_lossy(&read_head(reader, &dir.join(key), PROBE_MAX).data).trim().to_owned()
}

/// Copies the flash partitions of one GPU and describes them.
///
/// Gives `nvm-<partition>.bin` per MTD device that was read and `nvm.txt` with one line per
/// device: its name, size, the bytes read and their SHA-256, or why it was skipped. `dev_dir`
/// holds the `mtd<N>ro` nodes.
///
/// The nodes are read here and not through the [`Reader`]: a read takes seconds (about 2 MB/s
/// measured through the flash controller), more than the Reader's per-read limit, and the row's own
/// timeout and [`START_LIMIT`] bound it instead.
pub fn nvm_images(reader: &dyn Reader, os_path: &Path, dev_dir: &Path, dir_rel: &str) -> Vec<Produced> {
    let begun = Instant::now();
    nvm_images_with(
        reader,
        os_path,
        dev_dir,
        dir_rel,
        &|path, cap| read_file_bounded(path, cap, Keep::Head),
        &|| begun.elapsed(),
    )
}

/// [`nvm_images`] with the node read and the clock supplied.
///
/// A partition is read up to the smaller of [`NVM_PART_MAX`] and what is left of
/// [`NVM_TOTAL_MAX`], so the total is a hard limit. No partition is started once `elapsed` has
/// passed [`START_LIMIT`]: the rest are listed as skipped, and what was read is still returned.
pub fn nvm_images_with(
    reader: &dyn Reader,
    os_path: &Path,
    dev_dir: &Path,
    dir_rel: &str,
    read: &dyn Fn(&Path, Bytes) -> ReadResult,
    elapsed: &dyn Fn() -> Duration,
) -> Vec<Produced> {
    let list = format!("{dir_rel}nvm.txt");
    let targets = targets(os_path);
    if targets.is_empty() {
        return vec![skipped(list, NONE_FOUND)];
    }
    let mut taken = HashSet::new();
    let mut total = 0u64;
    let mut lines = Vec::new();
    let mut images = Vec::new();
    for target in &targets {
        let name = attribute(reader, &target.dir, "name");
        let size = attribute(reader, &target.dir, "size").parse::<u64>().ok();
        let mut entry = label(target, &name);
        if !taken.insert(entry.clone()) {
            entry = format!("{entry}-mtd{}", target.number);
            taken.insert(entry.clone());
        }
        let rel = format!("{dir_rel}nvm-{entry}.bin");
        let node = dev_dir.join(format!("mtd{}ro", target.number));
        let size_text = size.map_or_else(|| "unknown".to_owned(), |size| size.to_string());
        let head =
            format!("{entry}: name {} size {size_text}", if name.is_empty() { "unknown" } else { &name });
        let left = NVM_TOTAL_MAX.get().saturating_sub(total);
        let refusal = if elapsed() >= START_LIMIT {
            Some(format!("not started after {} s", START_LIMIT.as_secs()))
        } else if left == 0 {
            Some(format!("the total cap of {} is used up", NVM_TOTAL_MAX.cap_label()))
        } else {
            None
        };
        if let Some(reason) = refusal {
            lines.push(format!("{head}, skipped: {reason}"));
            images.push(skipped(rel, reason));
            continue;
        }
        let cap = Bytes(NVM_PART_MAX.get().min(left));
        let Some(mut image) = from_read(rel.clone(), read(&node, cap)) else {
            let reason = format!("{} does not exist", node.display());
            lines.push(format!("{head}, skipped: {reason}"));
            images.push(skipped(rel, reason));
            continue;
        };
        if matches!(image.status, Status::Collected | Status::Truncated) {
            image.data.shrink_to_fit();
            total = total.saturating_add(image.data.len() as u64);
            let cut = if image.status == Status::Truncated { " (cut at the size cap)" } else { "" };
            lines.push(format!("{head}, read {}{cut}, sha256 {}", image.data.len(), sha256_hex(&image.data)));
            image.via = node.to_string_lossy().into_owned();
        } else {
            lines.push(format!("{head}, {}: {}", image.status.name(), image.reason));
        }
        images.push(image);
    }
    let mut out = vec![collected(list, lines.join("\n") + "\n", "")];
    out.extend(images);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "nvm_tests.rs"]
mod tests;
