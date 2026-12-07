// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/wsl.rs`.

use std::fs;

use super::*;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::FsReader;

#[test]
fn inf_text_reads_utf16_and_eight_bit_files() {
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain("DriverVer = 1/2/2026,32.0.101.1\r\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    assert_eq!(driver_version(&inf_text(&utf16)).as_deref(), Some("1/2/2026,32.0.101.1"));
    let plain = b"[Version]\nSignature=\"$Windows NT$\"\ndriverver=10/15/2025,32.0.101.8136 ; comment\n";
    assert_eq!(driver_version(&inf_text(plain)).as_deref(), Some("10/15/2025,32.0.101.8136"));
    assert_eq!(driver_version("[Version]\n"), None);
}

#[test]
fn the_report_lists_the_driver_store_folders_with_their_versions() {
    let dir = PrivateTempDir::create("wsl").unwrap();
    let root = dir.path();
    assert!(!is_wsl(root));
    let folder = root.join("usr/lib/wsl/drivers/iigd_dch.inf_amd64_0123abcd");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(root.join("usr/lib/wsl/lib")).unwrap();
    fs::write(root.join("usr/lib/wsl/lib/libdxcore.so"), b"elf").unwrap();
    fs::write(folder.join("iigd_dch.inf"), b"DriverVer=10/15/2025,32.0.101.8136\n").unwrap();
    fs::write(folder.join("libze_intel_gpu_wsl.so.1"), b"12345").unwrap();
    fs::write(folder.join("igdext64.dll"), b"x").unwrap();
    assert!(is_wsl(root));
    let out = wsl_report(&FsReader::default(), root, "system/wsl.txt");
    let text = String::from_utf8_lossy(&out[0].data);
    assert!(text.starts_with("/dev/dxg: absent\n"), "{text}");
    assert!(text.contains("libdxcore.so 3\n"), "{text}");
    assert!(
        text.contains(
            "iigd_dch.inf_amd64_0123abcd: DriverVer 10/15/2025,32.0.101.8136\n  libze_intel_gpu_wsl.so.1 5\n"
        ),
        "{text}"
    );
    assert!(!text.contains("igdext64.dll"), "{text}");
}
