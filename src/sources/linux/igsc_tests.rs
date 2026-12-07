// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/igsc.rs`.

use super::*;

#[test]
fn listed_devices_are_the_quoted_device_paths() {
    let text = "Device [1] '/dev/mei1': 8086:e20b 8086:1100 0000:03:00.00\n\
                Device [2] '/dev/mei2': 8086:e20b 8086:1100 0000:83:00.00\n\
                Device [3] '/dev/mei1': duplicate\n\
                Device [4] 'not a path'\n\
                garbage '\n";
    assert_eq!(listed_devices(text), ["/dev/mei1", "/dev/mei2"]);
    assert!(listed_devices("No device found\n").is_empty());
}

#[test]
fn a_call_is_written_with_how_it_ended() {
    let ok = ChildResult {
        outcome: ChildOutcome::Exited(0),
        output: b"Device: /dev/mei1\nFW Version: DG02_1.3268\n\n".to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    assert_eq!(
        format_call("igsc fw version --device /dev/mei1", &ok),
        "igsc fw version --device /dev/mei1:\n  Device: /dev/mei1\n  FW Version: DG02_1.3268\n"
    );
    let failed =
        ChildResult { outcome: ChildOutcome::Exited(1), output: b"Error: not supported\n".to_vec(), ..ok };
    assert_eq!(format_call("igsc x", &failed), "igsc x: (exit code 1)\n  Error: not supported\n");
}
