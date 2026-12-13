// SPDX-License-Identifier: MIT
//! The use-case map in `docs/use-cases.md`: the document is the one [`map::doc_section`] renders,
//! and every bundle entry the map names is one the tool writes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod map;

use std::path::Path;

use map::{Platform, USE_CASES, alternatives, doc_section, matches};

/// The markers around the generated part of `docs/use-cases.md`.
const DOC_BEGIN: &str = "<!-- use-cases:begin (generated from tests/use_cases/map.rs) -->\n";
const DOC_END: &str = "<!-- use-cases:end -->\n";

/// Every entry pattern of `platform`, alternatives split.
fn patterns(platform: Platform) -> Vec<&'static str> {
    USE_CASES
        .iter()
        .flat_map(|case| case.layers)
        .flat_map(|layer| layer.entries.on(platform))
        .flat_map(|entry| alternatives(entry))
        .collect()
}

/// The paths of `tests/golden/linux-sources.txt` (the `--list --full` table of the test host).
fn linux_golden_paths() -> Vec<&'static str> {
    let text = include_str!("../golden/linux-sources.txt");
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    let (path, why) = (header.find("PATH").unwrap(), header.find("WHY").unwrap());
    lines.filter(|l| !l.trim().is_empty()).map(|l| l[path..why].trim()).collect()
}

/// The paths of `tests/golden/windows-sources.txt`.
fn windows_golden_paths() -> Vec<&'static str> {
    include_str!("../golden/windows-sources.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

#[test]
fn placeholders_and_stars_match_within_one_segment() {
    assert!(matches("devices/<dev>/bars.txt", "devices/0000-03-00.0/bars.txt"));
    assert!(matches("dumps/<dev>/pmt-crashlog*.bin", "dumps/0000-03-00.0/pmt-crashlog2.bin"));
    assert!(matches("pci/<dev>/lspci-vvv-*", "pci/0000-03-00.0/lspci-vvv-0000-00-01.0.txt"));
    assert!(matches("dumps/<dev>/", "dumps/0000-03-00.0/"));
    assert!(matches("system/id.txt", "system/id.txt"));
    assert!(!matches("devices/<dev>/bars.txt", "devices/a/b/bars.txt"));
    assert!(!matches("dumps/<dev>/", "dumps/0000-03-00.0/pmt-crashlog1.bin"));
    assert!(!matches("system/id.txt", "system/id.txt.bak"));
    assert!(!matches("tools/coredump-*.txt", "tools/coredumpctl.txt"));
}

/// The entries the writer adds after the sources, in every bundle; they have no source row.
const WRITER_ENTRIES: &[&str] = &["timeline.txt", "results.txt", "manifest.json"];

#[test]
fn every_linux_entry_names_a_row_of_the_golden_table() {
    let golden = linux_golden_paths();
    for pattern in patterns(Platform::Linux).into_iter().filter(|p| !WRITER_ENTRIES.contains(p)) {
        assert!(golden.iter().any(|path| matches(pattern, path)), "{pattern} matches no Linux row");
    }
}

#[test]
fn every_windows_entry_names_a_known_path() {
    let golden = windows_golden_paths();
    // xpu-smi rows depend on the devices, and the --trace rows exist only with --trace; neither is
    // in the golden list.
    let unlisted =
        |pattern: &str| pattern.starts_with("xpu-smi/<dev>/") || pattern.starts_with("tools/gpu-trace.");
    for pattern in
        patterns(Platform::Windows).into_iter().filter(|p| !unlisted(p) && !WRITER_ENTRIES.contains(p))
    {
        assert!(golden.iter().any(|path| matches(pattern, path)), "{pattern} matches no Windows path");
    }
}

#[test]
fn every_layer_has_an_owner_a_check_and_a_record_where_it_applies() {
    for case in USE_CASES {
        assert!(!case.layers.is_empty(), "{}", case.name);
        for platform in [Platform::Linux, Platform::Windows] {
            let checked = case.layers.iter().any(|layer| !layer.entries.on(platform).is_empty());
            assert!(checked, "{} has nothing on {}", case.name, platform.name());
        }
        for layer in case.layers {
            assert!(!layer.projects.is_empty(), "{} has no owner", layer.name);
            assert!(!layer.entries.linux.is_empty() || !layer.entries.windows.is_empty(), "{}", layer.name);
            for platform in [Platform::Linux, Platform::Windows] {
                assert_eq!(
                    layer.checks.on(platform).is_empty(),
                    layer.entries.on(platform).is_empty(),
                    "{} on {}: a layer the bundle records needs a check command, and only it",
                    layer.name,
                    platform.name()
                );
            }
        }
    }
    let mut names: Vec<&str> = USE_CASES.iter().map(|case| case.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), USE_CASES.len(), "use case names repeat");
}

#[test]
fn every_owner_says_where_to_report() {
    for project in USE_CASES.iter().flat_map(|case| case.layers).flat_map(|layer| layer.projects) {
        let report = project.report;
        assert!(!report.is_empty(), "{}", project.name);
        if report.contains("://") {
            assert!(report.starts_with("https://"), "{report}");
        }
        if project.url.starts_with("https://github.com/") {
            assert_eq!(report, format!("{}/issues", project.url), "{}", project.name);
        }
    }
}

#[test]
fn the_document_is_the_generated_one() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/use-cases.md");
    let doc = std::fs::read_to_string(&path).unwrap();
    let start = doc.find(DOC_BEGIN).expect("the document has the begin marker") + DOC_BEGIN.len();
    let end = start + doc[start..].find(DOC_END).expect("the document has the end marker");
    let want = doc_section();
    if doc[start..end] != want {
        if std::env::var_os("XE_BLESS").is_some() {
            std::fs::write(&path, format!("{}{want}{}", &doc[..start], &doc[end..])).unwrap();
            return;
        }
        panic!("docs/use-cases.md differs from tests/use_cases/map.rs; rerun with XE_BLESS=1 to update");
    }
}
