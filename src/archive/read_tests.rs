// SPDX-License-Identifier: MIT
//! Unit tests for `src/archive/read.rs`, on archives written by the zip writer.

use std::time::SystemTime;

use super::*;
use crate::archive::zip::ZipWriter;

#[test]
fn entries_written_stored_or_deflated_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.zip");
    let mut zip = ZipWriter::create(&path).unwrap();
    let long = "kernel log line\n".repeat(1000);
    zip.add("system/uname.txt", b"release: 7.3.5\n", SystemTime::now()).unwrap();
    zip.add("kernel/kmsg.txt", long.as_bytes(), SystemTime::now()).unwrap();
    zip.finish().unwrap();

    let mut reader = ZipReader::open(&path).unwrap();
    let names: Vec<&str> = reader.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["system/uname.txt", "kernel/kmsg.txt"]);
    assert_eq!(reader.read("system/uname.txt", Bytes::kib(1)).unwrap().unwrap(), b"release: 7.3.5\n");
    assert_eq!(reader.read("kernel/kmsg.txt", Bytes::mib(1)).unwrap().unwrap(), long.as_bytes());
    assert_eq!(reader.read("kernel/kmsg.txt", Bytes(16)).unwrap().unwrap(), b"kernel log line\n");
    assert_eq!(reader.read("absent", Bytes::kib(1)).unwrap(), None);
}

#[test]
fn a_file_that_is_not_a_zip_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("not.zip");
    std::fs::write(&path, b"hello").unwrap();
    let error = ZipReader::open(&path).unwrap_err();
    assert!(error.ends_with("not a zip archive (no end of central directory)"), "{error}");
    assert!(ZipReader::open(&dir.path().join("missing.zip")).is_err());
}
