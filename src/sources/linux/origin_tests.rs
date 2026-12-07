// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/origin.rs`.

use super::*;

#[test]
fn pacman_sync_lines_keep_installed_gpu_packages_in_repository_order() {
    let text = "cachyos-v3 bash 5.3.20-2 [installed]\n\
                cachyos-extra-v3 intel-compute-runtime 26.40.40196.8-1.1 [installed]\n\
                cachyos-extra-v3 intel-media-sdk 23.2.2-1.1\n\
                extra intel-compute-runtime 26.40.40196.8-1 [installed: 26.40.40196.8-1.1]\n\
                extra mesa 1:26.3.1-5 [installed]\n\
                malformed\n";
    assert_eq!(
        pacman_sync_lines(text),
        [
            "cachyos-extra-v3\tintel-compute-runtime\t26.40.40196.8-1.1\t[installed]",
            "extra\tintel-compute-runtime\t26.40.40196.8-1\t[installed: 26.40.40196.8-1.1]",
            "extra\tmesa\t1:26.3.1-5\t[installed]",
        ]
    );
}

#[test]
fn pacman_foreign_lines_keep_gpu_packages_only() {
    let text = "proton-ge-custom-bin 1:GE_Proton11_12-1\nintel-compute-runtime-legacy-bin 24.35-1\n";
    assert_eq!(pacman_foreign_lines(text), ["intel-compute-runtime-legacy-bin 24.35-1"]);
}

#[test]
fn dpkg_names_are_installed_gpu_packages_only() {
    let text =
        "libze1\tii \nlibze-intel-gpu1\tii \nintel-opencl-icd\trc \nbash\tii \nlibze1\tii \nbad line\n";
    assert_eq!(dpkg_installed_gpu_packages(text), ["libze-intel-gpu1", "libze1"]);
}

#[test]
fn apt_policy_is_cut_to_the_installed_version_and_its_repositories() {
    let text = "libze1:\n\
                \x20 Installed: 1.20.2-1~24.04~ppa1\n\
                \x20 Candidate: 1.20.2-1~24.04~ppa1\n\
                \x20 Version table:\n\
                \x20*** 1.20.2-1~24.04~ppa1 500\n\
                \x20       500 https://ppa.launchpadcontent.net/kobuk-team/intel-graphics/ubuntu noble/main amd64 Packages\n\
                \x20       100 /var/lib/dpkg/status\n\
                \x20    1.13.1-1 500\n\
                \x20       500 http://archive.ubuntu.com/ubuntu noble/universe amd64 Packages\n\
                intel-opencl-icd:\n\
                \x20 Installed: 25.18-1\n\
                \x20 Candidate: 25.18-1\n\
                \x20 Version table:\n\
                \x20    26.1-1 400\n\
                \x20       400 http://other.example.com noble/main amd64 Packages\n\
                \x20*** 25.18-1 100\n\
                \x20       100 /var/lib/dpkg/status\n";
    assert_eq!(
        apt_policy_origins(text),
        [
            "libze1:",
            "  Installed: 1.20.2-1~24.04~ppa1",
            "  Candidate: 1.20.2-1~24.04~ppa1",
            " *** 1.20.2-1~24.04~ppa1 500",
            "        500 https://ppa.launchpadcontent.net/kobuk-team/intel-graphics/ubuntu noble/main amd64 Packages",
            "        100 /var/lib/dpkg/status",
            "intel-opencl-icd:",
            "  Installed: 25.18-1",
            "  Candidate: 25.18-1",
            " *** 25.18-1 100",
            "        100 /var/lib/dpkg/status",
        ]
    );
}

#[test]
fn a_failed_query_says_why() {
    let result = ChildResult {
        outcome: ChildOutcome::Exited(2),
        output: b"error: no cache\nmore\n".to_vec(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    assert_eq!(output_or_reason("q", &result).unwrap_err(), "q: exit code 2: error: no cache");
    let missing = ChildResult {
        outcome: ChildOutcome::NotFound,
        output: Vec::new(),
        truncated: false,
        elapsed: Duration::ZERO,
    };
    assert_eq!(output_or_reason("q", &missing).unwrap_err(), "q: not installed");
}
