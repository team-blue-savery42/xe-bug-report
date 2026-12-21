// SPDX-License-Identifier: MIT
//! End-to-end tests of the binary on Linux.
//!
//! They need no Intel GPU and no xpu-smi: the sources that depend on either are skipped with a
//! reason, which is itself part of what is tested. Every bundle run uses `--minimal --samples 0`
//! and an explicit `--timeout`, so a run takes a few seconds.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{Invocation, ListRow, Zip};
use serde_json::Value;

/// The generous per-run deadline passed to every bundle run.
const TIMEOUT: &str = "120";

/// Runs `--minimal` into `dir/b.zip` with extra arguments and parses the result.
fn minimal_bundle(dir: &Path, extra: &[&str]) -> (common::Run, Zip) {
    minimal_bundle_with(Invocation::new(), dir, extra)
}

fn minimal_bundle_with(invocation: Invocation, dir: &Path, extra: &[&str]) -> (common::Run, Zip) {
    let output = dir.join("b.zip");
    let run = invocation
        .args(["--minimal", "--samples", "0", "--timeout", TIMEOUT, "--output"])
        .args([output.as_os_str()])
        .args(extra)
        .run();
    assert_eq!(run.code, 0, "stdout: {}\nstderr: {}", run.stdout, run.stderr);
    let zip = Zip::open(&output).expect("the archive parses");
    (run, zip)
}

fn sources_of(manifest: &Value) -> &Vec<Value> {
    manifest["sources"].as_array().expect("sources is an array")
}

// ---- help, version, bad arguments ----

#[test]
fn help_and_version_exit_zero() {
    for flag in ["--help", "-h"] {
        let run = common::run([flag]);
        assert_eq!(run.code, 0, "{flag}: {}", run.stderr);
        assert!(run.stdout.contains("Usage: xe-bug-report"), "{flag}: {}", run.stdout);
        for option in ["--output", "--device", "--minimal", "--full", "--list", "--json", "--timeout"] {
            assert!(run.stdout.contains(option), "{flag}: help does not mention {option}");
        }
    }
    for flag in ["--version", "-v"] {
        let run = common::run([flag]);
        assert_eq!(run.code, 0, "{flag}: {}", run.stderr);
        let expected = format!("xe-bug-report {}", env!("CARGO_PKG_VERSION"));
        assert!(run.stdout.starts_with(&expected), "{flag}: {}", run.stdout);
    }
}

#[test]
fn bad_arguments_exit_one_with_a_plain_message() {
    let cases: &[&[&str]] = &[
        &["--bogus"],
        &["--samples", "abc"],
        &["--samples", "3601"],
        &["--since", "0m"],
        &["--since", "400d"],
        &["--timeout", "-1"],
        &["--device", "not-an-address"],
        &["--minimal", "--full"],
        &["positional"],
    ];
    for args in cases {
        let run = common::run(*args);
        assert_eq!(run.code, 1, "{args:?}: {}{}", run.stdout, run.stderr);
        assert!(run.stdout.is_empty(), "{args:?}: stdout {:?}", run.stdout);
        assert!(run.stderr.starts_with("xe-bug-report: "), "{args:?}: {}", run.stderr);
        assert!(run.stderr.contains("--help"), "{args:?}: {}", run.stderr);
    }
}

#[test]
fn bad_arguments_with_json_print_an_error_object() {
    let cases: &[&[&str]] =
        &[&["--bogus"], &["--samples", "abc"], &["--since", "0m"], &["--minimal", "--full"]];
    for args in cases {
        let run = common::run(args.iter().copied().chain(["--json"]));
        assert_eq!(run.code, 1, "{args:?}: {}{}", run.stdout, run.stderr);
        let doc: Value =
            serde_json::from_str(&run.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {}", run.stdout));
        let object = doc.as_object().expect("an object");
        assert_eq!(object.keys().collect::<Vec<_>>(), ["errno", "error"], "{args:?}");
        assert_eq!(object["errno"], 1);
        assert!(object["error"].as_str().is_some_and(|e| !e.is_empty()), "{args:?}: {doc}");
    }
}

#[test]
fn an_absent_device_is_an_error_naming_it() {
    // No machine has a GPU at this address.
    let run = common::run(["--device", "ffff:ff:1f.7", "--json"]);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let doc: Value = serde_json::from_str(&run.stdout).expect("valid JSON");
    assert_eq!(doc["errno"], 1);
    assert!(doc["error"].as_str().is_some_and(|e| e.contains("ffff:ff:1f.7")), "{doc}");
}

#[test]
fn a_process_that_is_not_running_is_an_error_naming_it() {
    // Above the kernel's largest pid (2^22).
    let run = common::run(["--pid", "4194305", "--json"]);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let doc: Value = serde_json::from_str(&run.stdout).expect("valid JSON");
    assert_eq!(doc["error"], "No process with id 4194305 is running on this system");
}

#[test]
fn a_named_process_of_the_same_user_is_described() {
    // The test process itself: same user, so every file is readable.
    let pid = std::process::id().to_string();
    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &["--pid", &pid]);
    let manifest = zip.manifest().unwrap();
    for file in ["status.txt", "environment.txt", "libraries.txt"] {
        let path = format!("processes/{pid}/{file}");
        let row = sources_of(&manifest).iter().find(|s| s["path"] == path.as_str());
        let row = row.unwrap_or_else(|| panic!("{path} is not in the manifest"));
        assert_eq!(row["status"], "collected", "{row}");
    }
    let status = String::from_utf8(zip.read_named(&format!("processes/{pid}/status.txt")).unwrap()).unwrap();
    assert!(status.starts_with("comm: ") && status.contains("\nThreads: "), "{status}");
    assert!(status.contains("threads (tid, state, wchan):\n"), "{status}");
}

#[test]
fn an_attachment_that_does_not_exist_is_an_error_naming_it() {
    let dir = common::temp_dir();
    let missing = dir.path().join("no-such-kernel.spv");
    let run = Invocation::new().args(["--json", "--attach"]).args([missing.as_os_str()]).run();
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let doc: Value = serde_json::from_str(&run.stdout).expect("valid JSON");
    let error = doc["error"].as_str().unwrap();
    assert!(error.starts_with("cannot attach ") && error.contains("no-such-kernel.spv"), "{error}");
}

#[test]
fn attachments_are_bundled_text_redacted_and_binary_as_is() {
    let src = common::temp_dir();
    let dump = src.path().join("igc-dump");
    std::fs::create_dir(&dump).unwrap();
    std::fs::write(dump.join("build.log"), "built on 192.168.17.4\n").unwrap();
    let binary = b"\x03\x02\x23\x07\0\x00192.168.17.4\0".to_vec();
    std::fs::write(src.path().join("kernel.spv"), &binary).unwrap();
    let out = common::temp_dir();
    let (_, zip) = minimal_bundle(
        out.path(),
        &["--attach", src.path().join("kernel.spv").to_str().unwrap(), "--attach", dump.to_str().unwrap()],
    );
    assert_eq!(zip.read_named("attachments/1-kernel.spv/kernel.spv").unwrap(), binary);
    let log = String::from_utf8(zip.read_named("attachments/2-igc-dump/build.log").unwrap()).unwrap();
    assert_eq!(log, "built on <ipv4>\n");
    let manifest = zip.manifest().unwrap();
    for path in ["attachments/1-kernel.spv/kernel.spv", "attachments/2-igc-dump/build.log"] {
        let row = sources_of(&manifest).iter().find(|s| s["path"] == path).expect("a manifest row");
        assert_eq!(row["status"], "collected", "{row}");
    }
}

// ---- --list ----

fn golden_rows() -> Vec<ListRow> {
    common::parse_table(include_str!("golden/linux-sources.txt")).expect("the golden table parses")
}

/// The golden rows' alternatives, one entry per ` | `-separated path.
fn golden_keys() -> Vec<(String, String, String)> {
    let mut keys = Vec::new();
    for row in golden_rows() {
        for alternative in row.path.split(" | ") {
            let generic = common::generic_path(&alternative.replace("<bridge>", "<dev>"));
            keys.push((row.profile.clone(), row.needs.clone(), generic));
        }
    }
    keys
}

fn list(args: &[&str]) -> Vec<ListRow> {
    let run = common::run(args.iter().copied().chain(["--list"]));
    assert_eq!(run.code, 0, "{args:?}: {}", run.stderr);
    assert!(run.stdout.starts_with("PROFILE  NEEDS"), "{}", run.stdout);
    common::parse_table(&run.stdout).expect("the list parses")
}

#[test]
fn list_full_matches_the_golden_table() {
    let rows = list(&["--full"]);
    assert!(rows.len() >= 30, "only {} rows", rows.len());
    let golden = golden_keys();
    let mut last_golden = 0;
    for row in &rows {
        let key = (row.profile.clone(), row.needs.clone(), common::generic_path(&row.path));
        let Some(position) = golden.iter().position(|g| *g == key) else {
            panic!("{key:?} is not in tests/golden/linux-sources.txt (and is not a per-device row)");
        };
        assert!(position >= last_golden, "{key:?} is out of the golden order");
        last_golden = position;
        assert!(!row.why.is_empty(), "{key:?} has no reason");
    }
    // Rows that need nothing about this host are always listed.
    for path in ["system/os-release", "kernel/kmsg.txt", "xpu-smi/version.txt", "xpu-smi/discovery.json"] {
        assert!(rows.iter().any(|r| r.path == path), "{path} is missing from --list --full");
    }
}

#[test]
fn the_opt_in_rows_are_listed_only_when_asked() {
    let plain = list(&["--full"]);
    assert!(!plain.iter().any(|r| r.path == "devices/probe.txt" || r.path.starts_with("processes/")));
    let pid = std::process::id().to_string();
    let rows = list(&["--minimal", "--probe", "--pid", &pid]);
    let probe = rows.iter().find(|r| r.path == "devices/probe.txt").expect("the probe row");
    assert_eq!((probe.profile.as_str(), probe.needs.as_str()), ("minimal", "device_access"));
    let process = rows.iter().find(|r| r.path == format!("processes/{pid}/")).expect("the process row");
    assert_eq!((process.profile.as_str(), process.needs.as_str()), ("minimal", "root"));
}

#[test]
fn list_profiles_nest() {
    let paths =
        |rows: Vec<ListRow>| rows.into_iter().map(|r| r.path).collect::<std::collections::BTreeSet<_>>();
    let minimal = paths(list(&["--minimal"]));
    let default = paths(list(&[]));
    let full = paths(list(&["--full"]));
    assert!(!minimal.is_empty());
    assert!(minimal.is_subset(&default), "minimal has paths the default list lacks");
    assert!(default.is_subset(&full), "the default list has paths --full lacks");
    assert!(minimal.len() < default.len() && default.len() < full.len());
    assert!(list(&["--minimal"]).iter().all(|r| r.profile == "minimal"));
}

// ---- the bundle ----

#[test]
fn a_minimal_bundle_is_a_valid_zip_with_the_manifest_last() {
    let dir = common::temp_dir();
    let (run, zip) = minimal_bundle(dir.path(), &[]);

    assert_eq!(common::check_archive(&zip), Vec::<String>::new());
    assert_eq!(zip.entries.last().map(|e| e.name.as_str()), Some("manifest.json"));

    let manifest = zip.manifest().expect("the manifest parses");
    common::check_manifest(&manifest).expect("the manifest follows tests/golden/manifest-keys.txt");
    assert_eq!(manifest["profile"], "minimal");
    assert_eq!(manifest["redaction"], serde_json::json!(["serials", "hostname", "users", "addresses"]));
    assert!(manifest.get("since_minutes").is_none());
    let created = manifest["created"].as_str().expect("created is a string");
    assert!(created.len() == 20 && created.ends_with('Z') && created.as_bytes()[10] == b'T', "{created}");
    assert_eq!(manifest["tool"]["version"], env!("CARGO_PKG_VERSION"));

    // The compression field describes the entries.
    let deflated = zip.entries.iter().any(|e| e.method == 8);
    assert_eq!(manifest["compression"], if deflated { "deflate" } else { "stored" });

    // Every source that was collected as a file has its entry; every entry belongs to a source.
    let sources = sources_of(&manifest);
    let names = zip.names();
    for source in sources {
        let path = source["path"].as_str().unwrap();
        let status = source["status"].as_str().unwrap();
        if status == "collected" && !path.ends_with('/') {
            assert!(names.contains(&path), "{path} is collected but has no entry");
        }
        if status == "skipped" {
            assert!(source.get("reason").is_some(), "{path} is skipped without a reason");
        }
    }
    // The writer's own entries: the timeline, the gathered check results and the manifest.
    let own = ["timeline.txt", "results.txt", "manifest.json"];
    assert_eq!(names.iter().rev().take(3).rev().copied().collect::<Vec<_>>(), own);
    for name in names.iter().filter(|n| !own.contains(n)) {
        let owned = sources.iter().any(|s| {
            let path = s["path"].as_str().unwrap();
            path == *name || (path.ends_with('/') && name.starts_with(path))
        });
        assert!(owned, "entry {name} belongs to no manifest source");
    }

    // The report agrees with the manifest.
    let count = |status: &str| sources.iter().filter(|s| s["status"].as_str() == Some(status)).count();
    let (complete, partial) = (count("collected"), count("truncated"));
    let missing = sources.len() - complete - partial;
    // The path is shell-quoted in the report when it holds unusual characters, so it is not
    // compared literally.
    assert!(run.stdout.starts_with("Wrote ") && run.stdout.contains("b.zip"), "{}", run.stdout);
    let mut counts = format!("  {} sources: {complete} complete", sources.len());
    if partial > 0 {
        counts.push_str(&format!(", {partial} partial"));
    }
    if missing > 0 {
        counts.push_str(&format!(", {missing} not collected"));
    }
    assert!(run.stdout.contains(&counts), "{} (expected {counts})", run.stdout);
    if partial + missing > 0 {
        assert!(
            run.stdout.contains("Details: unzip -p ") && run.stdout.contains("manifest.json"),
            "{}",
            run.stdout
        );
    }
    // Warnings (for example a slow enumeration on a loaded host) may appear; nothing else may.
    for line in run.stderr.lines() {
        assert!(line.starts_with("xe-bug-report: "), "unexpected stderr line {line:?}");
    }

    // Nothing else was left in the directory, in particular no .partial.
    let left: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, ["b.zip"]);
}

#[test]
fn unzip_accepts_the_archive() {
    if !common::on_path("unzip") {
        eprintln!("unzip is not installed; skipping");
        return;
    }
    let dir = common::temp_dir();
    minimal_bundle(dir.path(), &[]);
    let output = std::process::Command::new("unzip")
        .arg("-t")
        .arg(dir.path().join("b.zip"))
        .output()
        .expect("run unzip");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "unzip -t failed: {text}{}", String::from_utf8_lossy(&output.stderr));
    assert!(text.contains("No errors detected"), "{text}");
}

#[test]
fn an_existing_output_is_refused_before_a_trace_is_recorded() {
    let dir = common::temp_dir();
    let target = dir.path().join("b.zip");
    std::fs::write(&target, b"keep me").unwrap();
    let args: [&std::ffi::OsStr; 5] =
        ["--minimal".as_ref(), "--trace".as_ref(), "5".as_ref(), "--output".as_ref(), target.as_os_str()];
    let run = common::run(args);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("already exists"), "{}", run.stderr);
    // Neither a recording nor the notice that none is made: the trace was not started.
    assert!(!run.stderr.contains("GPU trace"), "{}", run.stderr);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn an_existing_output_is_refused_and_left_alone() {
    let dir = common::temp_dir();
    let target = dir.path().join("b.zip");
    std::fs::write(&target, b"keep me").unwrap();
    let args: [&std::ffi::OsStr; 5] =
        ["--minimal".as_ref(), "--samples".as_ref(), "0".as_ref(), "--output".as_ref(), target.as_os_str()];

    let run = common::run(args);
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    assert!(run.stderr.contains("already exists"), "{}", run.stderr);
    assert!(run.stderr.contains(&target.display().to_string()), "{}", run.stderr);

    let run = common::run(args.into_iter().chain(["--json".as_ref()]));
    assert_eq!(run.code, 1);
    let doc: Value = serde_json::from_str(&run.stdout).expect("valid JSON");
    assert_eq!(doc["errno"], 1);
    assert!(doc["error"].as_str().is_some_and(|e| e.contains("already exists")), "{doc}");

    assert_eq!(std::fs::read(&target).unwrap(), b"keep me");
    assert!(!dir.path().join("b.zip.partial").exists());
}

#[test]
fn json_output_survives_a_non_utf8_path() {
    let dir = common::temp_dir();
    let name = std::ffi::OsStr::from_bytes(b"b-\xff\xfe.zip");
    let output = dir.path().join(name);

    // An error naming the path.
    std::fs::write(&output, b"x").unwrap();
    let run = Invocation::new().args(["--minimal", "--json", "--output"]).args([output.as_os_str()]).run();
    assert_eq!(run.code, 1, "{}{}", run.stdout, run.stderr);
    let doc: Value = serde_json::from_str(&run.stdout).expect("the error is valid JSON");
    assert_eq!(doc["errno"], 1);
    assert!(doc["error"].as_str().is_some_and(|e| e.contains("already exists")), "{doc}");
    std::fs::remove_file(&output).unwrap();

    // The success object naming the path.
    let run = Invocation::new()
        .args(["--minimal", "--samples", "0", "--timeout", TIMEOUT, "--json", "--output"])
        .args([output.as_os_str()])
        .run();
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let doc: Value = serde_json::from_str(&run.stdout).expect("the result is valid JSON");
    let object = doc.as_object().expect("an object");
    assert_eq!(
        object.keys().collect::<Vec<_>>(),
        ["status", "file", "collected", "truncated", "skipped", "timed_out", "failed", "bytes"]
    );
    assert_eq!(object["status"], "OK");
    assert!(object["file"].as_str().is_some_and(|f| f.contains('\u{FFFD}')), "{doc}");
    assert!(object["collected"].as_u64().unwrap() > 0);
    assert!(object["bytes"].as_u64().unwrap() > 0);
    let zip = Zip::open(&output).expect("the archive is where the path said");
    assert!(common::check_archive(&zip).is_empty());
}

// ---- xpu-smi ----

fn assert_xpu_smi_skipped(manifest: &Value) {
    let rows: Vec<&Value> =
        sources_of(manifest).iter().filter(|s| s["path"].as_str().unwrap().starts_with("xpu-smi/")).collect();
    assert!(!rows.is_empty(), "the manifest lists no xpu-smi source");
    for row in rows {
        assert_eq!(row["status"], "skipped", "{row}");
        assert_eq!(row["reason"], "xpu-smi not found", "{row}");
    }
    assert!(manifest.get("xpu_smi").is_none(), "xpu_smi is present although none was found");
}

#[test]
fn without_xpu_smi_on_path_every_xpu_smi_source_is_skipped() {
    let empty = common::temp_dir();
    let dir = common::temp_dir();
    let invocation = Invocation::new().env("PATH", empty.path());
    let (_, zip) = minimal_bundle_with(invocation, dir.path(), &[]);
    assert!(common::check_archive(&zip).is_empty());
    assert_xpu_smi_skipped(&zip.manifest().unwrap());
}

#[test]
fn an_explicit_xpu_smi_that_does_not_exist_skips_the_xpu_smi_sources() {
    let dir = common::temp_dir();
    let missing = dir.path().join("no-such-xpu-smi");
    let (_, zip) = minimal_bundle(dir.path(), &["--xpu-smi", missing.to_str().unwrap()]);
    assert_xpu_smi_skipped(&zip.manifest().unwrap());
}

#[test]
fn a_stub_xpu_smi_is_run_and_recorded_in_the_manifest() {
    let dir = common::temp_dir();
    let stub = dir.path().join("xpu-smi-stub");
    std::fs::write(&stub, "#!/bin/sh\necho 'Version: 9.9.9.stub'\necho 'second line'\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = common::temp_dir();
    let (_, zip) = minimal_bundle(out.path(), &["--xpu-smi", stub.to_str().unwrap()]);
    let manifest = zip.manifest().unwrap();
    common::check_manifest(&manifest).unwrap();
    assert_eq!(manifest["xpu_smi"]["version"], "Version: 9.9.9.stub");
    // The stub path is under the temp dir, whose name holds no user name worth redacting.
    assert!(manifest["xpu_smi"]["path"].as_str().is_some_and(|p| p.ends_with("xpu-smi-stub")));
    let version = String::from_utf8(zip.read_named("xpu-smi/version.txt").unwrap()).unwrap();
    assert!(version.contains("Version: 9.9.9.stub"), "{version}");
}

#[test]
fn a_tool_from_the_configuration_file_gets_its_full_path_as_argv0() {
    // Tools such as icpx find their installation from argv[0]; one placed outside PATH by the
    // configuration file must not be started with the bare name. system/gpu-runtime.txt runs
    // `ocloc --version` by name and is in the minimal profile.
    // A script cannot see argv[0] (the kernel passes the script path to the interpreter), so the
    // stub is a small program built with the rustc that builds these tests.
    let dir = common::temp_dir();
    let source = dir.path().join("argv0.rs");
    std::fs::write(
        &source,
        "fn main() { println!(\"argv0={}\", std::env::args().next().unwrap_or_default()); }\n",
    )
    .unwrap();
    let stub = dir.path().join("ocloc-stub");
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let built = std::process::Command::new(rustc).arg("-o").arg(&stub).arg(&source).status().unwrap();
    assert!(built.success(), "rustc failed");
    let config_home = dir.path().join("config");
    std::fs::create_dir_all(config_home.join("xe-bug-report")).unwrap();
    std::fs::write(
        config_home.join("xe-bug-report/config"),
        format!("[tools]\nocloc = {}\n", stub.display()),
    )
    .unwrap();
    let out = common::temp_dir();
    let (_, zip) =
        minimal_bundle_with(Invocation::new().env("XDG_CONFIG_HOME", &config_home), out.path(), &[]);
    let runtime = String::from_utf8(zip.read_named("system/gpu-runtime.txt").unwrap()).unwrap();
    assert!(runtime.contains(&format!("argv0={}", stub.display())), "{runtime}");
}

/// A stub `xpu-smi` with the given shell body, in a temporary directory.
fn stub_xpu_smi(dir: &Path, body: &str) -> std::path::PathBuf {
    let stub = dir.join("xpu-smi-stub");
    std::fs::write(&stub, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    stub
}

#[test]
fn children_cannot_write_core_files() {
    // A crashing child must not leave a core file with its memory in the user's directory: the
    // limit is zero for the collector and so for everything it starts.
    let dir = common::temp_dir();
    let stub = stub_xpu_smi(dir.path(), "echo \"Version: 1\"; echo \"core limit: $(ulimit -c)\"");
    let out = common::temp_dir();
    let (_, zip) = minimal_bundle(out.path(), &["--xpu-smi", stub.to_str().unwrap()]);
    let version = String::from_utf8(zip.read_named("xpu-smi/version.txt").unwrap()).unwrap();
    assert!(version.contains("core limit: 0\n"), "{version}");
}

#[test]
fn a_child_killed_by_a_signal_is_failed_with_the_signal_named() {
    let dir = common::temp_dir();
    let stub = stub_xpu_smi(dir.path(), "echo 'about to die'; kill -KILL $$");
    let out = common::temp_dir();
    let (_, zip) = minimal_bundle(out.path(), &["--xpu-smi", stub.to_str().unwrap()]);
    let manifest = zip.manifest().unwrap();
    let row = sources_of(&manifest)
        .iter()
        .find(|s| s["path"] == "xpu-smi/version.txt")
        .expect("the version source is listed");
    assert_eq!(row["status"], "failed", "{row}");
    assert_eq!(row["reason"], "killed by signal 9 (SIGKILL)", "{row}");
    assert_eq!(row["exit"], 137, "{row}");
}

#[test]
fn the_kernel_state_and_container_facts_are_collected_without_privileges() {
    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &[]);
    let manifest = zip.manifest().unwrap();
    let status_of = |path: &str| {
        sources_of(&manifest)
            .iter()
            .find(|s| s["path"] == path)
            .map(|s| s["status"].as_str().unwrap().to_owned())
    };
    assert_eq!(status_of("system/state.txt").as_deref(), Some("collected"));
    assert_eq!(status_of("system/platform-devices.txt").as_deref(), Some("collected"));
    let state = String::from_utf8(zip.read_named("system/state.txt").unwrap()).unwrap();
    assert!(state.contains("kernel.tainted: "), "{state}");
    assert!(state.contains("kernel version: Linux version "), "{state}");

    // The cgroup v2 marker of a containerised or systemd process must survive address redaction.
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if cgroup.starts_with("0::/") {
        let container = String::from_utf8(zip.read_named("system/container.txt").unwrap()).unwrap();
        assert!(container.contains("/proc/self/cgroup: 0::/"), "{container}");
        assert!(!container.contains("<ipv6>"), "{container}");
    }
}

#[test]
fn the_gpu_states_are_reported_unless_ignored() {
    let status_of = |zip: &Zip| {
        let manifest = zip.manifest().unwrap();
        let row =
            sources_of(&manifest).iter().find(|s| s["path"] == "system/gpu-states.txt").unwrap().clone();
        (row["status"].as_str().unwrap().to_owned(), row["reason"].as_str().map(str::to_owned))
    };
    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &[]);
    assert_eq!(status_of(&zip).0, "collected");
    let report = String::from_utf8(zip.read_named("system/gpu-states.txt").unwrap()).unwrap();
    assert!(report.starts_with("result: "), "{report}");
    assert!(report.contains("\npanic_on_warn: "), "{report}");
    // The first line is the result that reaches results.txt and the report on stdout.
    let first = report.lines().next().unwrap().strip_prefix("result: ").unwrap();
    let results = String::from_utf8(zip.read_named("results.txt").unwrap()).unwrap();
    assert!(results.contains(&format!("system/gpu-states.txt\n  {first}\n")), "{results}");
    let (run, _) = minimal_bundle(common::temp_dir().path(), &[]);
    assert!(run.stdout.contains(&format!("system/gpu-states.txt: {first}")), "{}", run.stdout);

    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &["--ignore-gpu-state"]);
    assert_eq!(
        status_of(&zip),
        ("skipped".to_owned(), Some("not tracked: --ignore-gpu-state was given".to_owned()))
    );
    assert!(zip.find("system/gpu-states.txt").is_none());
}

// ---- redaction ----

/// Names that identify no one; the rules leave them alone.
const GENERIC_NAMES: &[&str] = &[
    "root",
    "nobody",
    "daemon",
    "system",
    "administrator",
    "local service",
    "network service",
    "localhost",
    "localhost.localdomain",
];

fn identifying(name: &str) -> bool {
    name.len() >= 2 && !GENERIC_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

#[test]
fn the_host_and_user_names_appear_nowhere_in_a_redacted_bundle() {
    let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let names: Vec<String> =
        [hostname.trim().to_owned(), user.trim().to_owned()].into_iter().filter(|n| identifying(n)).collect();
    if names.is_empty() {
        eprintln!("host and user names are generic here; nothing to look for");
        return;
    }

    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &[]);
    for (name, data) in zip.read_all().expect("every entry inflates") {
        for secret in &names {
            assert!(
                !common::contains_name(name.as_bytes(), secret),
                "{secret:?} is in the entry name {name}"
            );
            assert!(!common::contains_name(&data, secret), "{secret:?} survives in {name}");
        }
    }
}

#[test]
fn no_redact_empties_the_rule_list() {
    let dir = common::temp_dir();
    let (_, zip) = minimal_bundle(dir.path(), &["--no-redact"]);
    let manifest = zip.manifest().unwrap();
    common::check_manifest(&manifest).unwrap();
    assert_eq!(manifest["redaction"], serde_json::json!([]));
    assert!(common::check_archive(&zip).is_empty());
}
