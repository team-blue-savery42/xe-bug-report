// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/windows/wsl.rs`. The `wsl.exe` output is as WSL 2.4 printed it;
//! on Unix a shell script stands in for `wsl.exe`.

use super::*;

const VERSION: &str = "WSL version: 2.4.11.0\r\nKernel version: 5.15.167.4-1\r\nWSLg version: 1.0.65\r\n\
MSRDC version: 1.2.5716\r\nDirect3D version: 1.611.1-81528511\r\n\
DXCore version: 10.0.26100.1-240331-1435.ge-release\r\nWindows version: 10.0.26100.3194\r\n";

const LIST: &str = "  NAME              STATE           VERSION\n\
* Ubuntu-24.04      Running         2\n\
  legacy            Stopped         1\n\
  Debian            Wird ausgeführt 2\n";

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn utf16_output_is_decoded_with_or_without_a_byte_order_mark() {
    assert_eq!(decode(&utf16("WSL version: 2.4.11.0\r\n")), "WSL version: 2.4.11.0\n");
    let mut marked = vec![0xff, 0xfe];
    marked.extend(utf16("Default Version: 2\r\n"));
    assert_eq!(decode(&marked), "Default Version: 2\n");
    assert_eq!(decode("Version de WSL : 2.4.11.0\r\n".as_bytes()), "Version de WSL : 2.4.11.0\n");
}

#[test]
fn the_version_line_names_wsl_direct3d_and_dxcore() {
    let text = decode(VERSION.as_bytes());
    assert_eq!(
        version_summary(&text).unwrap(),
        "WSL version 2.4.11.0 (Direct3D 1.611.1-81528511, DXCore 10.0.26100.1-240331-1435.ge-release)"
    );
    assert_eq!(version_summary("Version de WSL : 2.0.9.0\n").unwrap(), "WSL version 2.0.9.0");
    assert_eq!(version_summary(""), None);
}

#[test]
fn distributions_keep_the_default_mark_state_and_version() {
    assert_eq!(
        distributions(LIST),
        [
            "Ubuntu-24.04 (default, Running, WSL 2)",
            "legacy (Stopped, WSL 1)",
            "Debian (Wird ausgeführt, WSL 2)",
        ]
    );
    assert_eq!(
        distributions("Windows Subsystem for Linux has no installed distributions.\n"),
        Vec::<String>::new()
    );
}

#[cfg(unix)]
#[test]
fn every_call_runs_with_utf8_output_asked_for() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("wsl");
    std::fs::write(
        &script,
        "#!/bin/sh\ncase \"$1\" in\n\
         --version) printf 'WSL version: 2.4.11.0\\r\\nDirect3D version: 1.611.1\\r\\n' ;;\n\
         --status) echo \"utf8: $WSL_UTF8\" ;;\n\
         --list) echo 'Windows Subsystem for Linux has no installed distributions.'; exit 1 ;;\n\
         esac\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let produced = wsl_report_with("system/wsl.txt", &script.to_string_lossy());
    assert_eq!(produced.status, Status::Collected);
    let text = String::from_utf8(produced.data).unwrap();
    let results: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix("result: ")).collect();
    assert_eq!(
        results,
        [
            "WSL version 2.4.11.0 (Direct3D 1.611.1)",
            "wsl --list --verbose: exit 1: Windows Subsystem for Linux has no installed distributions.",
        ]
    );
    assert!(text.contains("[wsl --status]\nutf8: 1\n"), "{text}");
}

#[test]
fn a_host_without_wsl_skips_the_file() {
    let produced = wsl_report_with("system/wsl.txt", "/nonexistent/wsl.exe");
    assert_eq!(produced.status, Status::Skipped);
    assert_eq!(produced.reason, "wsl.exe is not installed");
}
