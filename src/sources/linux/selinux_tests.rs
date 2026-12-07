// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/selinux.rs`.

use super::*;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::FsReader;

const LOG: &str = "type=AVC msg=audit(1.1:2): avc:  denied  { read write } for  pid=9 comm=\"svc\" name=\"renderD128\" dev=\"devtmpfs\" scontext=system_u:system_r:svc_t:s0 tcontext=system_u:object_r:dri_device_t:s0 tclass=chr_file permissive=0\n\
type=AVC msg=audit(1.2:3): avc:  denied  { read } for  pid=9 comm=\"svc\" name=\"shadow\" tclass=file permissive=0\n\
type=AVC msg=audit(1.3:4): avc:  granted  { read } for name=\"renderD128\"\n\
type=SYSCALL msg=audit(1.1:2): arch=c000003e syscall=257 success=no exit=-13\n";

#[test]
fn only_gpu_denials_are_kept() {
    let kept = gpu_denials(LOG);
    assert_eq!(kept.len(), 1);
    assert!(kept[0].contains("dri_device_t"));
}

#[test]
fn the_source_reads_the_audit_log_or_says_why_not() {
    let dir = PrivateTempDir::create("audit").unwrap();
    let log = dir.path().join("audit.log");
    let absent = selinux_denials(&FsReader::default(), &log, "system/selinux-denials.txt");
    assert_eq!(absent[0].status, Status::Skipped);
    assert_eq!(absent[0].reason, "no audit log (auditd not running)");
    std::fs::write(&log, LOG).unwrap();
    let out = selinux_denials(&FsReader::default(), &log, "system/selinux-denials.txt");
    assert_eq!(out[0].status, Status::Collected);
    let text = String::from_utf8_lossy(&out[0].data);
    assert!(text.contains("renderD128") && !text.contains("shadow"), "{text}");
}
