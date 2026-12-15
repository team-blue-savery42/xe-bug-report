// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/rootfs.rs`.

use super::*;
use crate::sources::linux::testkit::put;
use std::os::unix::fs::symlink;

/// A host tree with a container root at `root/ctr` and a file the container must not reach at
/// `root/secret`.
fn tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ctr = dir.path().join("ctr");
    put(&ctr, "usr/lib/os-release", "container");
    put(dir.path(), "usr/lib/os-release", "host");
    put(dir.path(), "secret", "host secret");
    (dir, ctr)
}

#[test]
fn a_plain_path_resolves_under_the_root() {
    let (_dir, ctr) = tree();
    assert_eq!(resolve_in_root(&ctr, "/usr/lib/os-release").unwrap(), ctr.join("usr/lib/os-release"));
    assert_eq!(resolve_in_root(&ctr, "usr//lib/./os-release").unwrap(), ctr.join("usr/lib/os-release"));
    assert_eq!(resolve_in_root(&ctr, "/").unwrap(), ctr);
}

#[test]
fn an_absolute_link_is_resolved_in_the_container() {
    let (dir, ctr) = tree();
    symlink("/usr/lib/os-release", ctr.join("etc-os-release")).unwrap();
    let path = resolve_in_root(&ctr, "/etc-os-release").unwrap();
    assert_eq!(path, ctr.join("usr/lib/os-release"));
    assert_eq!(fs::read_to_string(path).unwrap(), "container");
    // The kernel would follow the same link to the host's file.
    assert_eq!(fs::read_to_string(dir.path().join("usr/lib/os-release")).unwrap(), "host");
}

#[test]
fn a_relative_link_continues_from_its_directory() {
    let (_dir, ctr) = tree();
    std::fs::create_dir_all(ctr.join("etc")).unwrap();
    symlink("../usr/lib/os-release", ctr.join("etc/os-release")).unwrap();
    assert_eq!(resolve_in_root(&ctr, "/etc/os-release").unwrap(), ctr.join("usr/lib/os-release"));
    // A link in the middle of the path, to a directory.
    symlink("usr/lib", ctr.join("l")).unwrap();
    assert_eq!(resolve_in_root(&ctr, "/l/os-release").unwrap(), ctr.join("usr/lib/os-release"));
}

#[test]
fn parent_directories_stop_at_the_container_root() {
    let (_dir, ctr) = tree();
    assert_eq!(resolve_in_root(&ctr, "/../../usr/lib/os-release").unwrap(), ctr.join("usr/lib/os-release"));
    symlink("../../../../secret", ctr.join("escape")).unwrap();
    // `secret` does not exist in the container, so the walk fails rather than reaching the host's.
    let err = resolve_in_root(&ctr, "/escape").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    put(&ctr, "secret", "container secret");
    let path = resolve_in_root(&ctr, "/escape").unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "container secret");
}

#[test]
fn a_loop_of_links_is_an_error() {
    let (_dir, ctr) = tree();
    symlink("/b", ctr.join("a")).unwrap();
    symlink("/a", ctr.join("b")).unwrap();
    let err = resolve_in_root(&ctr, "/a").unwrap_err();
    assert!(err.to_string().contains("too many levels"), "{err}");
    symlink("self", ctr.join("self")).unwrap();
    assert!(resolve_in_root(&ctr, "/self").is_err());
}

#[test]
fn a_chain_of_forty_links_resolves_and_forty_one_does_not() {
    let (_dir, ctr) = tree();
    symlink("/usr/lib/os-release", ctr.join("l0")).unwrap();
    for n in 1..=MAX_LINKS {
        symlink(format!("/l{}", n - 1), ctr.join(format!("l{n}"))).unwrap();
    }
    assert!(resolve_in_root(&ctr, &format!("/l{}", MAX_LINKS - 1)).is_ok());
    assert!(resolve_in_root(&ctr, &format!("/l{MAX_LINKS}")).is_err());
}

#[test]
fn a_missing_component_is_not_found() {
    let (_dir, ctr) = tree();
    assert_eq!(resolve_in_root(&ctr, "/etc/os-release").unwrap_err().kind(), io::ErrorKind::NotFound);
    // A file used as a directory.
    assert!(resolve_in_root(&ctr, "/usr/lib/os-release/x").is_err());
}
