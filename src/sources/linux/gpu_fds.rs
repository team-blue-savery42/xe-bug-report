// SPDX-License-Identifier: MIT
//! `processes/<pid>/gpu-fds.txt`: the DRM device nodes a process has open, as the process sees them
//! and as the host names them.
//!
//! A runtime that picks GPUs by the base name of a node (`renderD128`) misses a node that was
//! renamed on its way into a container, for example by a `--device` remap. The kernel identifies
//! the device by its number, so each descriptor is matched to the host node with the same number.
//! Only metadata is read: a device node is never opened.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

/// The device major number of the DRM nodes (`DRM_MAJOR` in the kernel's `drm_ioctl.h`).
pub const DRM_MAJOR: u32 = 226;
/// The most descriptors examined; the rest are counted.
pub const MAX_FDS: usize = 4096;
/// The most host nodes listed.
const MAX_HOST_NODES: usize = 256;

/// A descriptor that resolves to a DRM device node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenNode {
    pub fd: u32,
    /// The path as the process sees it: the target of the descriptor's link.
    pub path: String,
    pub rdev: u64,
}

/// The DRM descriptors of a process.
#[derive(Debug, Default)]
pub struct FdScan {
    pub nodes: Vec<OpenNode>,
    /// Descriptors beyond [`MAX_FDS`] in directory order, not examined.
    pub skipped: usize,
    /// Descriptors whose node could not be examined (closed meanwhile, or denied).
    pub errors: usize,
}

/// The character devices of the host's `/dev/dri`.
#[derive(Debug, Default)]
pub struct HostNodes {
    /// `(path, rdev)`, sorted by path.
    pub nodes: Vec<(String, u64)>,
    /// Why the directory could not be listed.
    pub error: Option<String>,
    /// Entries that could not be examined.
    pub errors: usize,
}

/// The major number of a device number, in the encoding of glibc's `gnu_dev_major`.
#[must_use]
pub fn dev_major(rdev: u64) -> u32 {
    u32::try_from(((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff)).unwrap_or_default()
}

/// The minor number of a device number, in the encoding of glibc's `gnu_dev_minor` (20 bits).
#[must_use]
pub fn dev_minor(rdev: u64) -> u32 {
    u32::try_from((rdev & 0xff) | ((rdev >> 12) & 0xf_ff00)).unwrap_or_default()
}

/// The device number of what `path` resolves to when that is a character device, None for any
/// other file; the node is never opened.
pub fn char_rdev(path: &Path) -> io::Result<Option<u64>> {
    let meta = fs::metadata(path)?;
    Ok(meta.file_type().is_char_device().then(|| meta.rdev()))
}

/// The DRM descriptors in `fd_dir` (`/proc/<pid>/fd`). `rdev_of` gives the device number behind a
/// descriptor; it is a parameter so that the scan can run over a fixture. Only the first
/// [`MAX_FDS`] descriptors in directory order are examined, not the lowest numbers.
pub fn scan_fds(fd_dir: &Path, rdev_of: impl Fn(&Path) -> io::Result<Option<u64>>) -> io::Result<FdScan> {
    let mut scan = FdScan::default();
    let mut fds: Vec<u32> = Vec::new();
    for entry in fs::read_dir(fd_dir)? {
        let Ok(entry) = entry else {
            scan.errors += 1;
            continue;
        };
        let Some(fd) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        if fds.len() < MAX_FDS {
            fds.push(fd);
        } else {
            scan.skipped += 1;
        }
    }
    fds.sort_unstable();
    for fd in fds {
        let link = fd_dir.join(fd.to_string());
        match rdev_of(&link) {
            Ok(Some(rdev)) if dev_major(rdev) == DRM_MAJOR => match fs::read_link(&link) {
                Ok(target) => {
                    scan.nodes.push(OpenNode { fd, path: target.to_string_lossy().into_owned(), rdev })
                }
                Err(_) => scan.errors += 1,
            },
            Ok(_) => {}
            Err(_) => scan.errors += 1,
        }
    }
    Ok(scan)
}

/// The character devices directly in `dev_dri`.
#[must_use]
pub fn host_nodes(dev_dri: &Path, rdev_of: impl Fn(&Path) -> io::Result<Option<u64>>) -> HostNodes {
    let mut host = HostNodes::default();
    let entries = match fs::read_dir(dev_dri) {
        Ok(entries) => entries,
        Err(e) => {
            host.error = Some(e.to_string());
            return host;
        }
    };
    for entry in entries.take(MAX_HOST_NODES) {
        let Ok(entry) = entry else {
            host.errors += 1;
            continue;
        };
        match rdev_of(&entry.path()) {
            Ok(Some(rdev)) => host.nodes.push((entry.path().to_string_lossy().into_owned(), rdev)),
            Ok(None) => {}
            Err(_) => host.errors += 1,
        }
    }
    host.nodes.sort_unstable();
    host
}

/// The last component of a path, without the ` (deleted)` the kernel appends to the link of a node
/// that was removed after the process opened it.
fn base_name(path: &str) -> &str {
    let path = path.strip_suffix(" (deleted)").unwrap_or(path);
    path.rsplit('/').next().unwrap_or(path)
}

/// The text of `gpu-fds.txt`: one line per open DRM node with its number, the host nodes that have
/// the same number and a note when none of them has the name the process uses. Paths are quoted
/// and escaped: a name can hold anything but a NUL.
#[must_use]
pub fn render(scan: &FdScan, host: &HostNodes) -> String {
    let mut text = String::from("fd path major:minor host-node\n");
    for node in &scan.nodes {
        let same: Vec<&str> =
            host.nodes.iter().filter(|(_, rdev)| *rdev == node.rdev).map(|(path, _)| path.as_str()).collect();
        let _ =
            write!(text, "{} {:?} {}:{} ", node.fd, node.path, dev_major(node.rdev), dev_minor(node.rdev));
        if host.error.is_some() {
            text.push_str("unknown");
        } else if same.is_empty() {
            text.push_str("none");
        } else {
            let quoted: Vec<String> = same.iter().map(|path| format!("{path:?}")).collect();
            text.push_str(&quoted.join(","));
            if !same.iter().any(|path| base_name(path) == base_name(&node.path)) {
                text.push_str(" name differs from host node");
            }
        }
        text.push('\n');
    }
    if scan.nodes.is_empty() {
        let complete = scan.errors == 0 && scan.skipped == 0;
        text.push_str(if complete {
            "(no DRM device node is open)\n"
        } else {
            "(no DRM device node found among the descriptors examined)\n"
        });
    }
    if scan.skipped > 0 {
        let _ = writeln!(
            text,
            "({} more descriptors not examined; the first {MAX_FDS} in directory order were)",
            scan.skipped
        );
    }
    if scan.errors > 0 {
        let _ = writeln!(text, "({} descriptors could not be examined)", scan.errors);
    }
    if let Some(error) = &host.error {
        let _ = writeln!(text, "(host /dev/dri not read: {error})");
    }
    if host.errors > 0 {
        let _ = writeln!(text, "({} host /dev/dri entries could not be examined)", host.errors);
    }
    text
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "gpu_fds_tests.rs"]
mod tests;
