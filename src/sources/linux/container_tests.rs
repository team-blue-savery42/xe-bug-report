// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/container.rs`.

use super::*;
use crate::bundle::source::{Keep, ReadOutcome, ReadResult, Status};
use crate::sources::linux::testkit::{FsReader, put, text_of};

const DPKG_STATUS: &str = "\
Package: libc6
Status: install ok installed
Version: 2.39-0ubuntu8

Package: intel-opencl-icd
Status: install ok installed
Architecture: amd64
Version: 24.35.30872.22-1
Description: Intel graphics compute runtime
 for OpenCL

Package: libze1
Status: deinstall ok config-files
Version: 1.17.0

Package: LIBIGC2
Version: 1.0.17
Status: install ok installed

Package: no-version-libze
Status: install ok installed
";

#[test]
fn dpkg_status_keeps_installed_gpu_packages() {
    assert_eq!(
        parse_dpkg_status(DPKG_STATUS),
        [
            ("intel-opencl-icd".to_owned(), "24.35.30872.22-1".to_owned()),
            ("LIBIGC2".to_owned(), "1.0.17".to_owned()),
            ("no-version-libze".to_owned(), String::new()),
        ]
    );
    assert!(parse_dpkg_status("").is_empty());
}

#[test]
fn python_names_are_normalised_as_pep_503() {
    assert_eq!(normalize_python_name("Intel_Extension.for__PyTorch"), "intel-extension-for-pytorch");
    for name in
        ["torch", "Torch", "intel_extension_for_pytorch", "pytorch-triton-xpu", "oneccl_bind_pt", "JAX"]
    {
        assert!(is_gpu_python(name), "{name}");
    }
    for name in ["numpy", "torchvision", "triton-lang", "jaxlib", ""] {
        assert!(!is_gpu_python(name), "{name}");
    }
}

#[test]
fn distribution_directory_names() {
    let parse = |name: &str| parse_distribution_dir(name);
    assert_eq!(parse("torch-2.5.1+xpu.dist-info"), Some(("torch".into(), "2.5.1+xpu".into())));
    assert_eq!(
        parse("intel_extension_for_pytorch-2.5.10+xpu.dist-info").unwrap().0,
        "intel_extension_for_pytorch"
    );
    assert_eq!(parse("dpctl-0.18.1-py3.10.egg-info"), Some(("dpctl".into(), "0.18.1".into())));
    assert_eq!(parse("openvino-2024.4.0.egg-info"), Some(("openvino".into(), "2024.4.0".into())));
    // The interpreter suffix goes only from an egg-info name, and only when it is well formed.
    assert_eq!(parse("dpctl-0.18.1-py3.10.dist-info"), Some(("dpctl".into(), "0.18.1-py3.10".into())));
    assert_eq!(parse("dpctl-0.18.1-py.egg-info"), Some(("dpctl".into(), "0.18.1-py".into())));
    assert_eq!(parse("dpctl-0.18.1-py3..10.egg-info"), Some(("dpctl".into(), "0.18.1-py3..10".into())));
    assert_eq!(parse("dpctl-0.18.1-pyx.egg-info"), Some(("dpctl".into(), "0.18.1-pyx".into())));
    assert_eq!(parse("dpctl--py3.10.egg-info"), Some(("dpctl".into(), "-py3.10".into())));
    assert_eq!(parse("torch"), None);
    assert_eq!(parse("torch.dist-info"), None);
    assert_eq!(parse("-1.0.dist-info"), None);
    assert_eq!(parse("torch-.dist-info"), None);
}

#[test]
fn the_full_capability_set_follows_cap_last_cap() {
    assert!(has_all_capabilities(0x1ff_ffff_ffff, 40));
    assert!(has_all_capabilities(u64::MAX, 40));
    assert!(!has_all_capabilities(0x1ff_ffff_fffe, 40));
    assert!(!has_all_capabilities(0xa804_25fb, 40));
    // A kernel with more capabilities than the process has set.
    assert!(!has_all_capabilities(0x1ff_ffff_ffff, 41));
    assert!(has_all_capabilities(u64::MAX, 63));
    assert!(has_all_capabilities(u64::MAX, u32::MAX));
}

/// A host at `root` and a process 42 whose mount namespace is `ns`.
fn fake_host(root: &Path, ns: &str) {
    std::fs::create_dir_all(root.join("proc/self/ns")).unwrap();
    std::os::unix::fs::symlink("mnt:[4026531841]", root.join("proc/self/ns/mnt")).unwrap();
    std::fs::create_dir_all(root.join("proc/42/ns")).unwrap();
    std::os::unix::fs::symlink(ns, root.join("proc/42/ns/mnt")).unwrap();
    put(root, "proc/sys/kernel/cap_last_cap", "40\n");
    put(root, "proc/42/status", "Name:\tapp\nCapEff:\t000001ffffffffff\n");
}

fn fake_container_root(root: &Path) {
    put(
        root,
        "proc/42/root/etc/os-release",
        "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nVERSION_ID=\"24.04\"\n",
    );
    put(root, "proc/42/root/var/lib/dpkg/status", DPKG_STATUS);
    let site = "proc/42/root/usr/local/lib/python3.12/dist-packages";
    put(root, &format!("{site}/torch-2.5.1+xpu.dist-info/METADATA"), "");
    put(root, &format!("{site}/numpy-2.0.0.dist-info/METADATA"), "");
    put(root, &format!("{site}/torch-2.5.1+xpu.dist-info/RECORD"), "");
    put(root, "proc/42/root/usr/lib/python3/dist-packages/dpctl-0.18.1-py3.12.egg-info/PKG-INFO", "");
    put(root, "proc/42/root/dev/dri/card0", "");
    put(root, "proc/42/root/dev/dri/renderD129", "");
}

fn report(root: &Path) -> Produced {
    container_report(&FsReader::default(), root, &root.join("proc/42"), "processes/42/container.txt")
}

#[test]
fn the_host_namespace_is_reported_as_such() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026531841]");
    fake_container_root(dir.path());
    let out = report(dir.path());
    assert_eq!(out.status, Status::Collected);
    assert_eq!(text_of(&out.data), "mount namespace: same as this tool (mnt:[4026531841])\n");
}

#[test]
fn a_container_is_described_from_its_root() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    fake_container_root(dir.path());
    let out = report(dir.path());
    assert_eq!(out.status, Status::Collected);
    assert_eq!(
        text_of(&out.data),
        "\
mount namespace: differs from this tool (process mnt:[4026532600], tool mnt:[4026531841])
capabilities: all capabilities
os pretty name: Ubuntu 24.04.1 LTS
os version id: 24.04

GPU packages (dpkg):
intel-opencl-icd 24.35.30872.22-1
LIBIGC2 1.0.17
no-version-libze

GPU Python packages:
dpctl 0.18.1 (/usr)
torch 2.5.1+xpu (/usr/local)

/dev/dri in the container:
card0
renderD129
"
    );
}

#[test]
fn a_partial_capability_set_is_printed() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    put(dir.path(), "proc/42/status", "CapEff:\t00000000a80425fb\n");
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("capabilities: CapEff 00000000a80425fb\n"), "{text}");
}

#[test]
fn an_rpm_root_says_the_database_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    put(dir.path(), "proc/42/root/usr/lib/os-release", "PRETTY_NAME='Fedora Linux 41'\nVERSION_ID=41\n");
    put(dir.path(), "proc/42/root/var/lib/rpm/rpmdb.sqlite", "");
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("os pretty name: Fedora Linux 41\nos version id: 41\n"), "{text}");
    assert!(text.contains("GPU packages: rpm database not read\n"), "{text}");
    assert!(text.contains("GPU Python packages:\n(none)\n"), "{text}");
    assert!(text.contains("/dev/dri in the container: absent\n"), "{text}");
}

#[test]
fn an_empty_root_says_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("os pretty name: (not found)\nos version id: (not found)\n"), "{text}");
    assert!(text.contains("GPU packages: no dpkg database found\n"), "{text}");
}

#[test]
fn a_process_that_has_exited_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let out = report(dir.path());
    assert_eq!(out.status, Status::Skipped);
    assert_eq!(out.reason, "the process has exited");
}

#[test]
fn nothing_is_run_and_the_command_line_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    fake_container_root(dir.path());
    put(dir.path(), "proc/42/cmdline", "app\0--token=secret\0");
    put(dir.path(), "proc/42/cwd/x", "");
    let reader = FsReader::default();
    let _ = container_report(&reader, dir.path(), &dir.path().join("proc/42"), "c");
    let asked = reader.asked.lock().unwrap();
    assert!(!asked.iter().any(|p| p.ends_with("cmdline") || p.contains("/cwd")), "{asked:?}");
}

#[test]
fn directory_walks_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..(MAX_DIR_ENTRIES + 10) {
        put(dir.path(), &format!("d/e{n:05}"), "");
    }
    let Access::Found(listing) = list_in_root(dir.path(), "/d") else { panic!() };
    assert_eq!(listing.entries.len(), MAX_DIR_ENTRIES);
    assert!(listing.truncated);
    assert_eq!(list_in_root(dir.path(), "/none"), Access::Absent);
    let many = (0..MAX_LISTED + 2).map(|n| n.to_string()).collect::<Vec<_>>();
    let mut text = String::new();
    list_section(&mut text, "t", &many);
    assert!(text.ends_with("(2 more not listed)\n"), "{text}");
}

#[test]
fn a_truncated_dev_dri_listing_says_so() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    for n in 0..=MAX_DIR_ENTRIES {
        put(dir.path(), &format!("proc/42/root/dev/dri/n{n:05}"), "");
    }
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("(listing truncated at 4096 entries)\n"), "{text}");
}

#[test]
fn too_many_python_directories_are_noted() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    for n in 0..=MAX_PYTHON_DIRS {
        std::fs::create_dir_all(dir.path().join(format!("proc/42/root/usr/lib/python3.{n}"))).unwrap();
    }
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("(Python directory listings truncated"), "{text}");
}

#[test]
fn links_in_the_container_are_resolved_in_the_container() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    // The host has its own files at the same absolute paths.
    put(dir.path(), "usr/lib/os-release", "PRETTY_NAME=\"Host OS\"\nVERSION_ID=1\n");
    put(dir.path(), "var/lib/real-status", "Package: libze-host\nStatus: install ok installed\nVersion: 9\n");
    put(dir.path(), "dev/dri/hostcard", "");
    let ctr = dir.path().join("proc/42/root");
    put(&ctr, "usr/lib/os-release", "PRETTY_NAME=\"Container OS\"\nVERSION_ID=2\n");
    put(&ctr, "var/lib/real-status", "Package: libze-ctr\nStatus: install ok installed\nVersion: 3\n");
    put(&ctr, "run/dri/renderD128", "");
    put(&ctr, "usr/lib/python3.12/site-packages/torch-2.5.dist-info/METADATA", "");
    std::fs::create_dir_all(ctr.join("etc")).unwrap();
    std::fs::create_dir_all(ctr.join("var/lib")).unwrap();
    std::fs::create_dir_all(ctr.join("dev")).unwrap();
    std::os::unix::fs::symlink("/usr/lib/os-release", ctr.join("etc/os-release")).unwrap();
    std::fs::create_dir_all(ctr.join("var/lib/dpkg")).unwrap();
    std::os::unix::fs::symlink("/var/lib/real-status", ctr.join("var/lib/dpkg/status")).unwrap();
    std::os::unix::fs::symlink("/run/dri", ctr.join("dev/dri")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("os pretty name: Container OS\nos version id: 2\n"), "{text}");
    assert!(text.contains("libze-ctr 3\n") && !text.contains("libze-host"), "{text}");
    assert!(
        text.contains("/dev/dri in the container:\nrenderD128\n") && !text.contains("hostcard"),
        "{text}"
    );
}

/// A reader that fails every read of one file name with `outcome`.
struct Failing(FsReader, &'static str, ReadOutcome);

impl Reader for Failing {
    fn read(&self, path: &Path, max: Bytes, keep: Keep) -> ReadResult {
        if path.file_name().is_some_and(|n| n == self.1) {
            return ReadResult { outcome: self.2, error: "I/O error".into(), ..Default::default() };
        }
        self.0.read(path, max, keep)
    }
}

#[test]
fn read_outcomes_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    fake_container_root(dir.path());
    // A read error is not "no dpkg database", even with an rpm database present.
    put(dir.path(), "proc/42/root/var/lib/rpm/rpmdb.sqlite", "");
    let root = dir.path().join("proc/42/root");
    let denied =
        render_root(&root_facts(&Failing(FsReader::default(), "status", ReadOutcome::Denied), &root, None));
    assert!(denied.contains("GPU packages: denied (needs root)\n"), "{denied}");
    let failed =
        render_root(&root_facts(&Failing(FsReader::default(), "status", ReadOutcome::Failed), &root, None));
    assert!(failed.contains("GPU packages: unreadable: I/O error\n"), "{failed}");
    assert!(!failed.contains("no dpkg database"), "{failed}");
    let os = render_root(&root_facts(
        &Failing(FsReader::default(), "os-release", ReadOutcome::Denied),
        &root,
        None,
    ));
    assert!(os.contains("os pretty name: denied (needs root)\nos version id: denied (needs root)\n"), "{os}");
}

#[test]
fn an_unresolvable_link_is_unreadable_not_absent() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    let ctr = dir.path().join("proc/42/root");
    std::fs::create_dir_all(ctr.join("etc")).unwrap();
    std::os::unix::fs::symlink("/etc/os-release", ctr.join("etc/os-release")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("os pretty name: unreadable: too many levels of symbolic links\n"), "{text}");
}

#[test]
fn a_tool_namespace_that_cannot_be_read_is_said() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    std::fs::remove_file(dir.path().join("proc/self/ns/mnt")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert!(
        text.starts_with("mount namespace: mnt:[4026532600] (this tool's could not be read)\n"),
        "{text}"
    );
}

#[test]
fn distribution_entries_that_are_not_directories_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    let site = "proc/42/root/usr/lib/python3.12/site-packages";
    put(dir.path(), &format!("{site}/torch-2.5.1.egg-info"), "a file, not a directory");
    put(dir.path(), &format!("{site}/vllm-0.6.dist-info/METADATA"), "");
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("GPU Python packages:\nvllm 0.6 (/usr)\n"), "{text}");
    assert!(!text.contains("torch"), "{text}");
}

#[test]
fn python_packages_are_found_in_virtual_environments_and_conda() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    let ctr = "proc/42/root";
    for (prefix, dist) in [
        ("opt/venv", "torch-2.9.0+xpu"),
        ("opt/venv", "vllm-0.10.2"),
        ("opt/conda", "triton-3.4.0"),
        ("opt/conda/envs/serve", "torch-2.8.0"),
    ] {
        put(
            dir.path(),
            &format!("{ctr}/{prefix}/lib/python3.12/site-packages/{dist}.dist-info/METADATA"),
            "",
        );
    }
    // Not under any searched prefix.
    put(dir.path(), &format!("{ctr}/srv/app/lib/python3.12/site-packages/jax-0.4.dist-info/METADATA"), "");
    let text = text_of(&report(dir.path()).data);
    assert!(
        text.contains(
            "GPU Python packages:\ntorch 2.8.0 (/opt/conda/envs/serve)\ntorch 2.9.0+xpu (/opt/venv)\n\
             triton 3.4.0 (/opt/conda)\nvllm 0.10.2 (/opt/venv)\n"
        ),
        "{text}"
    );
    assert!(!text.contains("jax"), "{text}");
}

#[test]
fn the_prefix_of_the_interpreter_of_the_process_is_searched() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    let site = "proc/42/root/srv/app/lib/python3.12/site-packages";
    put(dir.path(), &format!("{site}/jax-0.4.dist-info/METADATA"), "");
    std::os::unix::fs::symlink("/srv/app/bin/python3.12", dir.path().join("proc/42/exe")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("GPU Python packages:\njax 0.4 (/srv/app)\n"), "{text}");
    // A prefix that is also searched for another reason is listed once.
    put(dir.path(), "proc/42/root/opt/app/lib/python3.12/site-packages/jax-0.4.dist-info/METADATA", "");
    std::fs::remove_file(dir.path().join("proc/42/exe")).unwrap();
    std::os::unix::fs::symlink("/opt/app/bin/python3", dir.path().join("proc/42/exe")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert_eq!(text.matches("jax 0.4 (/opt/app)").count(), 1, "{text}");
}

#[test]
fn interpreter_prefixes_come_from_python_executables_only() {
    assert_eq!(interpreter_prefix("/opt/venv/bin/python3.12"), Some("/opt/venv"));
    assert_eq!(interpreter_prefix("/usr/bin/python3"), Some("/usr"));
    assert_eq!(interpreter_prefix("/bin/python3"), Some(""));
    assert_eq!(interpreter_prefix("/usr/bin/python"), None);
    assert_eq!(interpreter_prefix("/usr/bin/bash"), None);
    assert_eq!(interpreter_prefix("/opt/../bin/python3"), None);
    assert_eq!(interpreter_prefix("python3"), None);
}

#[test]
fn too_many_prefix_directories_are_noted() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path(), "mnt:[4026532600]");
    for n in 0..MAX_PREFIX_DIRS {
        std::fs::create_dir_all(dir.path().join(format!("proc/42/root/opt/p{n:02}"))).unwrap();
    }
    let text = text_of(&report(dir.path()).data);
    assert!(!text.contains("Python directory listings truncated"), "{text}");
    std::fs::create_dir_all(dir.path().join("proc/42/root/opt/extra")).unwrap();
    let text = text_of(&report(dir.path()).data);
    assert!(text.contains("(Python directory listings truncated"), "{text}");
}
