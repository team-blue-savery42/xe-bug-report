// SPDX-License-Identifier: MIT
//! Unit tests for `src/bundle/results.rs`.

use super::*;

const BUILD: &str = "Level Zero compile check: the graphics compiler builds a small SPIR-V kernel.\n\n\
result: 0000:00:02.0: built in 46 ms, native binary 4.7 KiB, kernel created\n\
result: 0000:03:00.0: zeModuleCreate returned 0x70000004 (ZE_RESULT_ERROR_MODULE_BUILD_FAILURE)\n\
\n\
[device 0]\nresult: not a summary line\n";

#[test]
fn only_the_first_block_near_the_top_counts() {
    assert_eq!(
        result_lines(BUILD.as_bytes()),
        [
            "0000:00:02.0: built in 46 ms, native binary 4.7 KiB, kernel created",
            "0000:03:00.0: zeModuleCreate returned 0x70000004 (ZE_RESULT_ERROR_MODULE_BUILD_FAILURE)",
        ]
    );
    let late = format!("{}result: too far down\n", "line\n".repeat(HEAD_LINES));
    assert_eq!(result_lines(late.as_bytes()), Vec::<String>::new());
    assert_eq!(result_lines(&[0xff, 0xfe, b'r', 0]), Vec::<String>::new());
    assert_eq!(result_lines(b"clinfo output\nNumber of platforms 1\n"), Vec::<String>::new());
}

#[test]
fn checks_are_gathered_in_order_and_written_whole() {
    let mut found = Vec::new();
    gather("tools/clinfo.txt", b"Number of platforms 1\n", &mut found);
    gather("tools/level-zero-build.txt", BUILD.as_bytes(), &mut found);
    let long = format!("Intro.\n\nresult: hint: {}\n", "x".repeat(300));
    gather("tools/level-zero-metrics.txt", long.as_bytes(), &mut found);
    assert_eq!(
        found.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        ["tools/level-zero-build.txt", "tools/level-zero-metrics.txt"]
    );
    let text = results_text(&found);
    assert!(
        text.contains("\ntools/level-zero-build.txt\n  0000:00:02.0: built in 46 ms, native binary 4.7 KiB"),
        "{text}"
    );
    assert!(text.contains(&"x".repeat(300)), "{text}");
    let shown = report_lines(&found);
    assert_eq!(shown.len(), 3);
    assert!(shown[0].starts_with("  tools/level-zero-build.txt: 0000:00:02.0: built in 46 ms"), "{shown:?}");
    assert_eq!(shown[2].chars().count(), SHOWN_MAX);
    assert!(shown[2].ends_with("..."));
    assert!(results_text(&[]).contains("(no check file in this bundle has results)"));
}
