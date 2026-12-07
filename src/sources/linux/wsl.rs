// SPDX-License-Identifier: MIT
//! The GPU stack of a WSL 2 guest.
//!
//! There the GPU is not a PCI device of the guest: it is reached through `/dev/dxg`, and the
//! user-mode drivers are the Linux libraries the Windows driver package ships, mounted from the
//! Windows driver store under `/usr/lib/wsl/drivers`. Which driver package that is, and its
//! version, decides what Level Zero and OpenCL load in the guest.

use std::fmt::Write as _;
use std::path::Path;

use crate::bundle::source::{Produced, ReadOutcome, Reader};
use crate::units::Bytes;

use super::debugfs::{collected, read_head};

/// The WSL library directory (`libdxcore.so`, `libd3d12.so`, ...).
pub const WSL_LIB_DIR: &str = "usr/lib/wsl/lib";
/// The mounted Windows driver store.
pub const WSL_DRIVERS_DIR: &str = "usr/lib/wsl/drivers";
/// Most driver store folders listed.
const FOLDERS_MAX: usize = 64;
/// Most files listed per folder.
const FILES_MAX: usize = 200;
/// Size cap of a driver `.inf` read for its `DriverVer` line.
const INF_MAX: Bytes = Bytes::mib(2);

/// Whether this looks like a WSL guest: the paravirtual GPU node or the WSL library mount exists.
#[must_use]
pub fn is_wsl(root: &Path) -> bool {
    root.join("dev/dxg").exists() || root.join("usr/lib/wsl").exists()
}

/// The text of an `.inf` file: UTF-16LE after a byte order mark, as Windows writes it, else 8-bit.
#[must_use]
pub fn inf_text(data: &[u8]) -> String {
    data.strip_prefix(&[0xff, 0xfe]).map_or_else(
        || String::from_utf8_lossy(data).into_owned(),
        |rest| {
            let units: Vec<u16> = rest.as_chunks::<2>().0.iter().copied().map(u16::from_le_bytes).collect();
            String::from_utf16_lossy(&units)
        },
    )
}

/// The `DriverVer` value of an `.inf` (`10/15/2025,32.0.101.8136`), the driver package version.
#[must_use]
pub fn driver_version(inf: &str) -> Option<String> {
    inf.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.split_once(';').map_or(value, |(value, _comment)| value);
        key.trim().eq_ignore_ascii_case("DriverVer").then(|| value.trim().to_owned())
    })
}

/// Sorted names in `dir`; empty when it cannot be listed.
fn names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_unstable();
    names
}

/// Whether `name` has the extension `ext`, in any case.
fn has_extension(name: &str, ext: &str) -> bool {
    Path::new(name).extension().is_some_and(|found| found.eq_ignore_ascii_case(ext))
}

/// Whether a driver store file is one the guest loads: a shared library (`lib*.so`, `lib*.so.1`),
/// an OpenCL ICD or a loader JSON manifest.
fn is_guest_driver_file(name: &str) -> bool {
    name.contains(".so") || has_extension(name, "icd") || has_extension(name, "json")
}

/// Size of a regular file (symbolic links are not followed), for the listing.
fn size_of(path: &Path) -> String {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta.len().to_string(),
        Ok(meta) if meta.is_dir() => "(directory)".to_owned(),
        Ok(_) => "(link)".to_owned(),
        Err(_) => "(unreadable)".to_owned(),
    }
}

/// `system/wsl.txt`: `/dev/dxg`, the WSL libraries and the driver store folders.
///
/// Each folder is listed with its driver version and the libraries and ICD files in it. Names and
/// sizes only; nothing is opened but the `.inf` files.
pub fn wsl_report(reader: &dyn Reader, root: &Path, rel_path: &str) -> Vec<Produced> {
    let mut text =
        format!("/dev/dxg: {}\n", if root.join("dev/dxg").exists() { "present" } else { "absent" });
    let _ = writeln!(text, "\n[/{WSL_LIB_DIR}]");
    let lib = root.join(WSL_LIB_DIR);
    let libs = names(&lib);
    if libs.is_empty() {
        text.push_str("(empty or absent)\n");
    }
    for name in libs.iter().take(FILES_MAX) {
        let _ = writeln!(text, "{name} {}", size_of(&lib.join(name)));
    }
    let drivers = root.join(WSL_DRIVERS_DIR);
    let _ = writeln!(text, "\n[/{WSL_DRIVERS_DIR}]");
    let folders = names(&drivers);
    if folders.is_empty() {
        text.push_str("(empty or absent)\n");
    }
    for folder in folders.iter().take(FOLDERS_MAX) {
        let dir = drivers.join(folder);
        let files = names(&dir);
        let version = files
            .iter()
            .filter(|name| has_extension(name, "inf"))
            .find_map(|name| {
                let read = read_head(reader, &dir.join(name), INF_MAX);
                if read.outcome != ReadOutcome::Read {
                    return None;
                }
                driver_version(&inf_text(&read.data))
            })
            .unwrap_or_else(|| "(no DriverVer)".to_owned());
        let _ = writeln!(text, "{folder}: DriverVer {version}");
        for name in files.iter().filter(|name| is_guest_driver_file(name)).take(FILES_MAX) {
            let _ = writeln!(text, "  {name} {}", size_of(&dir.join(name)));
        }
    }
    vec![collected(rel_path, text, "/dev/dxg; /usr/lib/wsl")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "wsl_tests.rs"]
mod tests;
