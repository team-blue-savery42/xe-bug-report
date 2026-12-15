// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/gpu_fds.rs`.

use super::*;
use crate::sources::linux::testkit::put;

const fn drm(minor: u64) -> u64 {
    (226 << 8) | minor
}

#[test]
fn device_numbers_use_the_glibc_layout() {
    assert_eq!((dev_major(drm(128)), dev_minor(drm(128))), (226, 128));
    assert_eq!((dev_major(0), dev_minor(0)), (0, 0));
    // Major 0x1000 and minor 0x123 need the bits above the 8-bit and 12-bit fields.
    let rdev = (0x1000 << 32) | (0x100 << 12) | 0x23;
    assert_eq!((dev_major(rdev), dev_minor(rdev)), (0x1000, 0x123));
}

/// The device number a fixture link stands for, by its target.
fn fake_rdev(path: &Path) -> io::Result<Option<u64>> {
    Ok(match fs::read_link(path)?.to_str().unwrap() {
        "/dev/dri/renderD129" => Some(drm(128)),
        "/dev/dri/card1" => Some(drm(1)),
        "/dev/null" => Some((1 << 8) | 3),
        _ => None,
    })
}

#[test]
fn only_drm_descriptors_are_kept_in_descriptor_order() {
    let dir = tempfile::tempdir().unwrap();
    for (fd, target) in [(10, "/dev/dri/renderD129"), (3, "/dev/null"), (4, "/dev/dri/card1"), (7, "/tmp/x")]
    {
        std::os::unix::fs::symlink(target, dir.path().join(fd.to_string())).unwrap();
    }
    put(dir.path(), "notanumber", "");
    let scan = scan_fds(dir.path(), fake_rdev).unwrap();
    let got: Vec<(u32, &str, u64)> = scan.nodes.iter().map(|n| (n.fd, n.path.as_str(), n.rdev)).collect();
    assert_eq!(got, [(4, "/dev/dri/card1", drm(1)), (10, "/dev/dri/renderD129", drm(128))]);
    assert_eq!((scan.skipped, scan.errors), (0, 0));
}

#[test]
fn the_descriptor_scan_is_bounded_and_says_which_were_examined() {
    let dir = tempfile::tempdir().unwrap();
    for fd in 0..(MAX_FDS + 5) {
        put(dir.path(), &fd.to_string(), "");
    }
    let scan = scan_fds(dir.path(), |_| Ok(None)).unwrap();
    assert!(scan.nodes.is_empty());
    assert_eq!(scan.skipped, 5);
    let text = render(&scan, &HostNodes::default());
    assert!(
        text.contains("(5 more descriptors not examined; the first 4096 in directory order were)"),
        "{text}"
    );
    assert!(text.contains("(no DRM device node found among the descriptors examined)"), "{text}");
}

#[test]
fn a_missing_descriptor_directory_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = scan_fds(&dir.path().join("fd"), |_| Ok(None)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn descriptors_that_cannot_be_examined_are_counted() {
    let dir = tempfile::tempdir().unwrap();
    for (fd, target) in [(3, "/dev/dri/card1"), (4, "/gone"), (5, "/gone")] {
        std::os::unix::fs::symlink(target, dir.path().join(fd.to_string())).unwrap();
    }
    let rdev = |path: &Path| {
        if path.ends_with("3") { fake_rdev(path) } else { Err(io::Error::from(io::ErrorKind::NotFound)) }
    };
    let scan = scan_fds(dir.path(), rdev).unwrap();
    assert_eq!((scan.nodes.len(), scan.errors), (1, 2));
    let text = render(&scan, &HostNodes::default());
    assert!(text.contains("(2 descriptors could not be examined)"), "{text}");
    let none = render(&FdScan { errors: 1, ..FdScan::default() }, &HostNodes::default());
    assert!(!none.contains("(no DRM device node is open)"), "{none}");
}

#[test]
fn a_regular_file_has_no_device_number() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "f", "x");
    assert_eq!(char_rdev(&dir.path().join("f")).unwrap(), None);
    assert!(char_rdev(&dir.path().join("absent")).is_err());
    // A real character device resolves; /dev/null is (1, 3).
    let null = char_rdev(Path::new("/dev/null")).unwrap();
    assert_eq!(null.map(|r| (dev_major(r), dev_minor(r))), Some((1, 3)));
}

#[test]
fn host_nodes_are_the_character_devices_of_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), "renderD128", "");
    put(dir.path(), "card0", "");
    put(dir.path(), "plain", "");
    put(dir.path(), "broken", "");
    let host = host_nodes(dir.path(), |p| match p.file_name().unwrap().to_str().unwrap() {
        "card0" => Ok(Some(drm(0))),
        "renderD128" => Ok(Some(drm(128))),
        "broken" => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
        _ => Ok(None),
    });
    let names: Vec<&str> = host.nodes.iter().map(|(p, _)| p.rsplit('/').next().unwrap()).collect();
    assert_eq!(names, ["card0", "renderD128"]);
    assert_eq!((host.errors, host.error), (1, None));
    let missing = host_nodes(&dir.path().join("none"), |_| Ok(Some(0)));
    assert!(missing.nodes.is_empty() && missing.error.is_some());
}

fn open(fd: u32, path: &str, rdev: u64) -> OpenNode {
    OpenNode { fd, path: path.to_owned(), rdev }
}

fn host(nodes: &[(&str, u64)]) -> HostNodes {
    HostNodes { nodes: nodes.iter().map(|(p, r)| ((*p).to_owned(), *r)).collect(), ..HostNodes::default() }
}

fn scan_of(nodes: Vec<OpenNode>) -> FdScan {
    FdScan { nodes, ..FdScan::default() }
}

#[test]
fn a_node_with_the_host_name_is_not_flagged() {
    let scan = scan_of(vec![open(5, "/dev/dri/renderD128", drm(128))]);
    assert_eq!(
        render(&scan, &host(&[("/dev/dri/renderD128", drm(128))])),
        "fd path major:minor host-node\n5 \"/dev/dri/renderD128\" 226:128 \"/dev/dri/renderD128\"\n"
    );
}

#[test]
fn a_renamed_node_is_flagged() {
    let scan = scan_of(vec![open(6, "/dev/dri/renderD128", drm(129))]);
    let nodes = host(&[("/dev/dri/renderD128", drm(128)), ("/dev/dri/renderD129", drm(129))]);
    let text = render(&scan, &nodes);
    assert!(
        text.ends_with(
            "6 \"/dev/dri/renderD128\" 226:129 \"/dev/dri/renderD129\" name differs from host node\n"
        ),
        "{text}"
    );
}

#[test]
fn a_deleted_node_keeps_its_note_and_is_not_flagged() {
    let scan = scan_of(vec![open(6, "/dev/dri/renderD128 (deleted)", drm(128))]);
    let text = render(&scan, &host(&[("/dev/dri/renderD128", drm(128))]));
    assert!(
        text.ends_with("6 \"/dev/dri/renderD128 (deleted)\" 226:128 \"/dev/dri/renderD128\"\n"),
        "{text}"
    );
}

#[test]
fn a_crafted_name_cannot_forge_rows_or_columns() {
    let scan = scan_of(vec![open(6, "/dev/dri/x\n7 /dev/dri/renderD128 226:128 none", drm(130))]);
    let text = render(&scan, &host(&[("/dev/dri/a b\n", drm(130))]));
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.contains(r#""/dev/dri/x\n7 /dev/dri/renderD128 226:128 none""#), "{text}");
    assert!(text.contains(r#""/dev/dri/a b\n""#), "{text}");
    let spaced = render(&scan_of(vec![open(1, "/a b", drm(1))]), &HostNodes::default());
    assert!(spaced.contains("1 \"/a b\" 226:1 none"), "{spaced}");
}

#[test]
fn a_node_the_host_does_not_have_says_none() {
    let scan = scan_of(vec![open(6, "/dev/dri/renderD130", drm(130))]);
    assert!(render(&scan, &HostNodes::default()).ends_with("6 \"/dev/dri/renderD130\" 226:130 none\n"));
}

#[test]
fn an_unreadable_host_directory_is_not_reported_as_none() {
    let scan = scan_of(vec![open(6, "/dev/dri/renderD130", drm(130))]);
    let host = HostNodes { error: Some("Permission denied".into()), errors: 2, ..HostNodes::default() };
    let text = render(&scan, &host);
    assert!(text.contains("226:130 unknown\n"), "{text}");
    assert!(text.contains("(host /dev/dri not read: Permission denied)"), "{text}");
    assert!(text.contains("(2 host /dev/dri entries could not be examined)"), "{text}");
}

#[test]
fn no_open_node_says_so() {
    assert!(render(&FdScan::default(), &HostNodes::default()).ends_with("(no DRM device node is open)\n"));
}
