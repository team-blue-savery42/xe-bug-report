// SPDX-License-Identifier: MIT
//! Path resolution inside another process's root directory.
//!
//! The kernel resolves an absolute symbolic link met under `/proc/<pid>/root` against the root of
//! the process that asks, so a container whose `/etc/os-release` links to `/usr/lib/os-release` is
//! read from the host instead. [`resolve_in_root`] walks the path itself and applies the
//! container's root to every absolute link.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The most symbolic links followed in one resolution; Linux allows 40 (`MAXSYMLINKS`).
pub const MAX_LINKS: usize = 40;

/// The names in `path` a walk visits: `..` is kept, a leading `/` and `.` are dropped.
fn components(path: &Path) -> impl DoubleEndedIterator<Item = OsString> {
    path.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_owned()),
        Component::ParentDir => Some(OsString::from("..")),
        Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
    })
}

/// The path under `root` (a host path such as `/proc/<pid>/root`) of `path`, which is absolute in
/// the container: no component of the result is a link. Absolute link targets restart at `root`,
/// relative ones continue from the directory that holds the link, and `..` stops at `root`. Every
/// component must exist. More than [`MAX_LINKS`] links is an error, as in the kernel.
pub fn resolve_in_root(root: &Path, path: &str) -> io::Result<PathBuf> {
    let mut pending: VecDeque<OsString> = components(Path::new(path)).collect();
    let mut resolved: Vec<OsString> = Vec::new();
    let mut links = 0;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            resolved.pop();
            continue;
        }
        let candidate = resolved.iter().fold(root.to_path_buf(), |dir, part| dir.join(part)).join(&name);
        if fs::symlink_metadata(&candidate)?.file_type().is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(io::Error::other("too many levels of symbolic links"));
            }
            let target = fs::read_link(&candidate)?;
            if target.is_absolute() {
                resolved.clear();
            }
            for part in components(&target).rev() {
                pending.push_front(part);
            }
        } else {
            resolved.push(name);
        }
    }
    Ok(resolved.iter().fold(root.to_path_buf(), |dir, part| dir.join(part)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "rootfs_tests.rs"]
mod tests;
