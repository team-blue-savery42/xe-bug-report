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

/// A one-entry archive written by the zip writer, as bytes, with the offset of its central header
/// and of its end record.
fn one_entry_archive(dir: &Path) -> (PathBuf, Vec<u8>, usize, usize) {
    let path = dir.join("b.zip");
    let mut zip = ZipWriter::create(&path).unwrap();
    zip.add("system/uname.txt", b"release: 7.3.5\n", SystemTime::now()).unwrap();
    zip.finish().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let find = |signature: u32| {
        bytes.windows(4).rposition(|w| w == signature.to_le_bytes()).expect("the record is there")
    };
    let (central, end) = (find(CENTRAL_HEADER_SIGNATURE), find(END_RECORD_SIGNATURE));
    (path, bytes, central, end)
}

#[test]
fn a_zip64_archive_is_refused_when_opened() {
    for field in [10, 12, 16] {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut bytes, _, end) = one_entry_archive(dir.path());
        let width = if field == 10 { 2 } else { 4 };
        bytes[end + field..end + field + width].fill(0xFF);
        std::fs::write(&path, &bytes).unwrap();
        let error = ZipReader::open(&path).unwrap_err();
        assert!(error.ends_with("zip64 archives are not supported"), "{field}: {error}");
    }
}

#[test]
fn an_entry_that_needs_zip64_is_refused_when_read() {
    for field in [20, 24, 42] {
        let dir = tempfile::tempdir().unwrap();
        let (path, mut bytes, central, _) = one_entry_archive(dir.path());
        bytes[central + field..central + field + 4].fill(0xFF);
        std::fs::write(&path, &bytes).unwrap();
        let mut reader = ZipReader::open(&path).unwrap();
        let error = reader.read("system/uname.txt", Bytes::kib(1)).unwrap_err();
        assert!(error.ends_with("zip64 entries are not supported"), "{field}: {error}");
    }
}
