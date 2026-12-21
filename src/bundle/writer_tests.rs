// SPDX-License-Identifier: MIT
//! Unit tests for `src/bundle/writer.rs`.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use super::*;
use crate::archive::local::local_entries;
use crate::bundle::source::{Profile, Touch};
use crate::pci::PciAddress;
use crate::procio::find_in_path;

/// The host this test bundle claims to come from.
const TEST_HOST: &str = "bench-host-7";

fn test_identity() -> redact::Context {
    redact::Context { hostnames: vec![TEST_HOST.to_owned()], user_names: Vec::new() }
}

/// Services that touch nothing on the host: the tests pass their own tables and gates.
const PLATFORM: Platform = Platform {
    table: |_| Vec::new(),
    device_gate: |_, _| None,
    gate_limit: Duration::from_secs(1),
    kernel_log_stamp: || None,
    identity: test_identity,
    identity_without_lookups: test_identity,
    os_description: || "Test OS 1.0".to_owned(),
    xpu_smi_version: |_| Some("xpu-smi version 9".to_owned()),
};

fn request(output: &Path) -> BundleRequest {
    BundleRequest {
        output: output.to_path_buf(),
        options: SourceOptions { profile: Profile::Default, ..SourceOptions::default() },
        rules: redact::Rules::none(),
        deadline: None,
        ignore_gpu_state: false,
    }
}

fn fake_sources(dir: &Path) -> Arc<[Source]> {
    fs::create_dir_all(dir.join("tree/sub")).unwrap();
    fs::write(dir.join("one.txt"), "hello\n").unwrap();
    fs::write(dir.join("tree/a"), "a").unwrap();
    fs::write(dir.join("tree/sub/b"), "b").unwrap();
    let sources = vec![
        Source::file("system/one.txt", dir.join("one.txt"), Profile::Minimal, "t"),
        Source::file("system/missing.txt", dir.join("missing"), Profile::Minimal, "t"),
        Source::tree("devices/d/sysfs/", dir.join("tree"), &["a", "sub/*"], Profile::Minimal, "t"),
        Source::command(
            "tools/out/",
            &["/bin/sh", "-c", "echo $0 > /dev/null; echo hi > \"$0/f\"; echo out", "{outdir}"],
            Profile::Minimal,
            "t",
        ),
        Source::builtin(
            "kernel/b.txt",
            Box::new(|_| {
                vec![crate::bundle::source::Produced {
                    rel_path: "kernel/b.txt".into(),
                    data: b"A check.\n\nresult: built\n\ndetails\n".to_vec(),
                    ..Default::default()
                }]
            }),
            Profile::Minimal,
            "t",
        ),
        Source::xpu_smi("xpu-smi/version.txt", &["-v".to_owned()], Profile::Minimal, "t"),
    ];
    sources.into()
}

fn unzip(args: &[&str], zip: &Path) -> Option<String> {
    let unzip = find_in_path("unzip")?;
    let output = Command::new(unzip).args(args).arg(zip).output().ok()?;
    assert!(output.status.success(), "unzip {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn entry_text(zip: &Path, name: &str) -> Option<String> {
    let unzip = find_in_path("unzip")?;
    let out = Command::new(unzip).arg("-p").arg(zip).arg(name).output().ok()?;
    assert!(out.status.success());
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn manifest_of(zip: &Path) -> Option<Value> {
    Some(serde_json::from_str(&entry_text(zip, "manifest.json")?).unwrap())
}

#[test]
fn the_default_name_is_utc_and_sortable() {
    let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(default_bundle_name(when), "xe-bug-report-20231114T221320Z.zip");
    let name = default_bundle_name(SystemTime::now());
    assert!(name.starts_with("xe-bug-report-") && name.ends_with("Z.zip"), "{name}");
    assert_eq!(name.len(), "xe-bug-report-YYYYMMDDTHHMMSSZ.zip".len());
}

#[test]
fn the_partial_path_appends_to_the_whole_name() {
    assert_eq!(partial_path(Path::new("/tmp/a.zip")), Path::new("/tmp/a.zip.partial"));
    assert_eq!(partial_path(Path::new("b")), Path::new("b.partial"));
}

#[test]
fn a_bundle_lists_manifest_last_and_passes_unzip() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let result = write_bundle_with(&request(&output), &PLATFORM, fake_sources(tmp.path())).unwrap();

    assert_eq!(result.artifacts.len(), 6);
    assert_eq!(result.archive_bytes.get(), fs::metadata(&output).unwrap().len());
    assert_eq!(result.compression, Compression::Deflate);
    assert!(!partial_path(&output).exists());
    let statuses: Vec<Status> = result.artifacts.iter().map(|a| a.status).collect();
    assert_eq!(
        statuses,
        [
            Status::Collected,
            Status::Skipped,
            Status::Collected,
            Status::Collected,
            Status::Collected,
            Status::Skipped
        ]
    );
    assert_eq!(result.artifacts[5].reason, "xpu-smi not found");

    let Some(test) = unzip(&["-t"], &output) else { return };
    assert!(test.contains("No errors detected"), "{test}");
    let list = unzip(&["-Z1"], &output).unwrap();
    let names: Vec<&str> = list.lines().collect();
    assert_eq!(
        names,
        [
            "system/one.txt",
            "devices/d/sysfs/a",
            "devices/d/sysfs/sub/b",
            "tools/out/stdout.txt",
            "tools/out/f",
            "kernel/b.txt",
            "timeline.txt",
            "results.txt",
            "manifest.json"
        ]
    );
    assert_eq!(result.results.len(), 2);
    let results = entry_text(&output, "results.txt").unwrap();
    assert!(results.contains("\nkernel/b.txt\n  built\n"), "{results}");
    assert!(results.ends_with("\ntimeline.txt\n  1 events, no GPU error\n"), "{results}");
    let timeline = entry_text(&output, "timeline.txt").unwrap();
    assert!(timeline.trim_end().ends_with("collection started  (manifest.json)"), "{timeline}");

    let manifest = manifest_of(&output).unwrap();
    assert_eq!(manifest["schema"], 1);
    assert_eq!(manifest["profile"], "default");
    assert_eq!(manifest["compression"], "deflate");
    assert_eq!(manifest["redaction"], serde_json::json!([]));
    assert!(manifest.get("identity").is_none());
    assert!(manifest.get("xpu_smi").is_none());
    let sources = manifest["sources"].as_array().unwrap();
    let paths: Vec<&str> = sources.iter().map(|s| s["path"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "system/one.txt",
            "system/missing.txt",
            "devices/d/sysfs/",
            "tools/out/",
            "kernel/b.txt",
            "xpu-smi/version.txt"
        ]
    );
    assert_eq!(sources[1]["reason"], "not present");
    assert_eq!(sources[2]["files"], 2);
    assert_eq!(sources[3]["files"], 2);
    assert_eq!(sources[5]["reason"], "xpu-smi not found");
}

#[test]
fn a_checkpoint_source_finds_the_earlier_entries_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("one.txt"), "hello\n").unwrap();
    let output = tmp.path().join("bundle.zip");
    let partial = partial_path(&output);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_by_source = Arc::clone(&seen);
    let sources = vec![
        Source::file("system/one.txt", tmp.path().join("one.txt"), Profile::Minimal, "t"),
        Source::builtin(
            "kernel/risky.txt",
            Box::new(move |_| {
                // What a crash at this point would leave behind.
                *seen_by_source.lock().unwrap() = fs::read(&partial).unwrap_or_default();
                Vec::new()
            }),
            Profile::Minimal,
            "t",
        )
        .checkpoint(),
    ];
    write_bundle_with(&request(&output), &PLATFORM, sources.into()).unwrap();
    let on_disk = seen.lock().unwrap().clone();
    assert_eq!(local_entries(&on_disk), [("system/one.txt".to_owned(), b"hello\n".to_vec())]);
}

#[test]
fn the_manifest_is_indented_by_two_and_ends_with_a_newline() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    write_bundle_with(&request(&output), &PLATFORM, fake_sources(tmp.path())).unwrap();
    let Some(text) = entry_text(&output, "manifest.json") else { return };
    assert!(text.starts_with("{\n  \"schema\": 1,\n"), "{text}");
    assert!(text.ends_with("}\n"), "{text}");
}

#[test]
fn xpu_smi_is_recorded_in_the_manifest_when_found() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let mut request = request(&output);
    request.options.xpu_smi = Some(PathBuf::from("/bin/sh"));
    let sources: Arc<[Source]> = vec![Source::xpu_smi(
        "xpu-smi/version.txt",
        &["-c".to_owned(), "echo xpu-smi version 9".to_owned()],
        Profile::Minimal,
        "t",
    )]
    .into();
    let result = write_bundle_with(&request, &PLATFORM, sources).unwrap();
    assert_eq!(result.artifacts[0].status, Status::Collected);
    let Some(manifest) = manifest_of(&output) else { return };
    assert_eq!(manifest["xpu_smi"]["path"], "/bin/sh");
    assert!(manifest["xpu_smi"]["version"].is_string());
}

#[test]
fn redaction_is_applied_and_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let host = TEST_HOST;
    fs::write(tmp.path().join("f.txt"), format!("on {host} up\n")).unwrap();
    let mut request = request(&output);
    request.rules = redact::Rules::default();
    let sources: Arc<[Source]> =
        vec![Source::file("system/f.txt", tmp.path().join("f.txt"), Profile::Minimal, "t")].into();
    write_bundle_with(&request, &PLATFORM, sources).unwrap();
    let Some(text) = entry_text(&output, "system/f.txt") else { return };
    assert!(!text.contains(host), "{text}");
    assert!(text.contains("<host>"), "{text}");
    let manifest = manifest_of(&output).unwrap();
    assert_eq!(manifest["redaction"], serde_json::json!(["serials", "hostname", "users", "addresses"]));
}

#[test]
fn an_expired_deadline_still_finishes_the_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let mut request = request(&output);
    request.deadline = Some(Instant::now());
    let result = write_bundle_with(&request, &PLATFORM, fake_sources(tmp.path())).unwrap();
    assert!(result.artifacts.iter().all(|a| a.status == Status::Skipped));
    assert!(result.artifacts.iter().all(|a| a.reason == "collector deadline reached"));
    let Some(test) = unzip(&["-t"], &output) else { return };
    assert!(test.contains("No errors detected"), "{test}");
    assert_eq!(unzip(&["-Z1"], &output).unwrap().trim(), "timeline.txt\nresults.txt\nmanifest.json");
}

#[test]
fn an_existing_output_is_refused_and_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("exists.zip");
    fs::write(&output, "x").unwrap();
    let error = write_bundle_with(&request(&output), &PLATFORM, fake_sources(tmp.path())).unwrap_err();
    assert!(matches!(error, Error::OutputExists(_)));
    assert_eq!(error.to_string(), format!("{} already exists", output.display()));
    assert_eq!(fs::read_to_string(&output).unwrap(), "x");
    assert!(!partial_path(&output).exists());
}

#[test]
fn an_unwritable_directory_is_reported_without_a_trace() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("no-such-dir/out.zip");
    let error = write_bundle_with(&request(&output), &PLATFORM, fake_sources(tmp.path())).unwrap_err();
    assert!(matches!(error, Error::OutputUnwritable { .. }), "{error}");
    assert!(error.to_string().starts_with("cannot create "), "{error}");
    assert!(!tmp.path().join("no-such-dir").exists());
}

#[test]
fn a_non_utf8_output_path_works() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join(OsStr::from_bytes(b"bad\xffname.zip"));
    let result = write_bundle_with(&request(&output), &PLATFORM, fake_sources(tmp.path())).unwrap();
    assert!(output.exists());
    let json = crate::bundle::summary::json_result(&result, &output);
    let text = json_text(&json, crate::bundle::summary::JSON_INDENT);
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert!(parsed["file"].as_str().unwrap().contains("bad"));
    if let Some(test) = unzip(&["-t"], &output) {
        assert!(test.contains("No errors detected"));
    }
}

#[test]
fn no_output_directory_survives_a_bundle() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let marker = tmp.path().join("dir");
    let script = format!("echo \"$0\" > {}; echo hi > \"$0/f\"", marker.display());
    let sources: Arc<[Source]> =
        vec![Source::command("tools/out/", &["/bin/sh", "-c", &script, "{outdir}"], Profile::Minimal, "t")]
            .into();
    let result = write_bundle_with(&request(&output), &PLATFORM, sources).unwrap();
    assert_eq!(result.artifacts[0].status, Status::Collected);
    let dir = PathBuf::from(fs::read_to_string(&marker).unwrap().trim());
    assert!(!dir.exists(), "{} survived", dir.display());
}

#[test]
fn the_backstop_fires_after_the_grace() {
    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    let started = Instant::now();
    let handle = spawn_backstop(Instant::now(), Duration::from_millis(150), move || {
        flag.store(true, Ordering::SeqCst);
    })
    .unwrap()
    .unwrap();
    assert!(!fired.load(Ordering::SeqCst));
    handle.join().unwrap();
    assert!(fired.load(Ordering::SeqCst));
    assert!(started.elapsed() >= Duration::from_millis(150));
}

#[test]
fn the_backstop_waits_for_the_deadline_plus_the_grace() {
    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    let deadline = Instant::now() + Duration::from_millis(200);
    let _handle = spawn_backstop(deadline, Duration::from_millis(200), move || {
        flag.store(true, Ordering::SeqCst);
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(250));
    assert!(!fired.load(Ordering::SeqCst), "fired before deadline + grace");
    std::thread::sleep(Duration::from_millis(400));
    assert!(fired.load(Ordering::SeqCst));
}

#[test]
fn a_backstop_beyond_the_clock_range_is_not_started() {
    let handle = spawn_backstop(Instant::now(), Duration::MAX, || panic!("must not fire")).unwrap();
    assert!(handle.is_none());
    assert_eq!(BACKSTOP_EXIT_CODE, 124);
    assert_eq!(BACKSTOP_GRACE, Duration::from_secs(60));
}

#[test]
fn leftovers_include_the_partial_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("x.zip");
    fs::write(partial_path(&output), "half").unwrap();
    // Not `remove_leftovers`: it removes the `{outdir}` of every test running in parallel.
    remove_partial(&output);
    assert!(!partial_path(&output).exists());
    remove_partial(&output);
}

/// Fails `bad` for the sources that go through its driver and nothing else.
#[derive(Debug)]
struct FailsOne {
    bad: PciAddress,
}

impl DeviceGate for FailsOne {
    fn refresh(&self) {}

    fn verdict(&self, touch: Touch) -> Option<String> {
        matches!(touch, Touch::Driver(bdf) if bdf == self.bad)
            .then(|| format!("not read: GPU {} is failed", self.bad))
    }
}

#[test]
fn a_gate_skips_the_sources_of_a_failed_gpu_in_the_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    fs::write(tmp.path().join("one.txt"), "hello\n").unwrap();
    let bad = PciAddress::parse("0000:03:00.0").unwrap();
    let good = PciAddress::parse("0000:04:00.0").unwrap();
    let file = |rel: &str, touch: Touch| {
        Source::file(rel, tmp.path().join("one.txt"), Profile::Minimal, "t").touches(touch)
    };
    let table: Arc<[Source]> = vec![
        file("devices/0000-03-00.0/a.txt", Touch::Driver(bad)),
        file("devices/0000-04-00.0/a.txt", Touch::Driver(good)),
        file("system/plain.txt", Touch::None),
    ]
    .into();
    let gate: Arc<dyn DeviceGate> = Arc::new(FailsOne { bad });
    write_bundle_with_gate(&request(&output), &PLATFORM, table, Some(gate)).unwrap();

    let Some(manifest) = manifest_of(&output) else { return };
    let seen: Vec<(&str, &str, Option<&str>)> = manifest["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["path"].as_str().unwrap(), s["status"].as_str().unwrap(), s["reason"].as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            ("devices/0000-03-00.0/a.txt", "skipped", Some("not read: GPU 0000:03:00.0 is failed")),
            ("devices/0000-04-00.0/a.txt", "collected", None),
            ("system/plain.txt", "collected", None),
        ]
    );
}

fn blocked_table(dir: &Path) -> Arc<[Source]> {
    fs::write(dir.join("one.txt"), "hello\n").unwrap();
    let gpu = PciAddress::parse("0000:03:00.0").unwrap();
    let file = |rel: &str, touch: Touch| {
        Source::file(rel, dir.join("one.txt"), Profile::Minimal, "t").touches(touch)
    };
    vec![
        file("devices/d/a.txt", Touch::Driver(gpu)),
        file("tools/all.txt", Touch::AllGpus),
        file("system/plain.txt", Touch::None),
    ]
    .into()
}

#[test]
fn a_detection_that_hangs_blocks_every_source_that_goes_through_a_gpu() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("bundle.zip");
    let request = request(&output);
    let hang = |_: &SourceOptions, _: bool| -> Option<Arc<dyn DeviceGate>> {
        std::thread::sleep(Duration::from_secs(5));
        None
    };
    let (gate, note) = detect_gate(&request, Duration::from_millis(50), hang);
    assert_eq!(note, Some("GPU state: detection timed out"));
    let result = write_archive(&request, &PLATFORM, blocked_table(tmp.path()), gate, note).unwrap();

    let reasons: Vec<(Status, &str)> =
        result.artifacts.iter().map(|a| (a.status, a.reason.as_str())).collect();
    assert_eq!(
        reasons,
        [
            (
                Status::Skipped,
                "not read: GPU state detection did not finish within 0 s; reading through the driver can hang or \
                 crash the host (--ignore-gpu-state reads it anyway)"
            ),
            (
                Status::Skipped,
                "not run: GPU state detection did not finish within 0 s; it opens every GPU, which can hang or \
                 crash the host (--ignore-gpu-state runs it anyway)"
            ),
            (Status::Collected, ""),
        ]
    );
    let lines: Vec<&str> = result.results.iter().flat_map(|r| r.lines.iter().map(String::as_str)).collect();
    assert!(lines.contains(&"GPU state: detection timed out"), "{lines:?}");
    if let Some(results) = entry_text(&output, "results.txt") {
        assert!(results.contains("GPU state: detection timed out"), "{results}");
    }
    let state = request.options.gate.get().unwrap();
    assert!(matches!(state, GateState::Off(why) if why.contains("detection timed out")), "{state:?}");
}

#[test]
fn a_detection_that_panics_is_a_failure_and_blocks_alike() {
    let tmp = tempfile::tempdir().unwrap();
    let request = request(&tmp.path().join("bundle.zip"));
    let panics = |_: &SourceOptions, _: bool| -> Option<Arc<dyn DeviceGate>> { panic!("detection broke") };
    let (gate, note) = detect_gate(&request, Duration::from_secs(5), panics);
    assert_eq!(note, Some("GPU state: detection failed"));
    let gate = gate.unwrap();
    let reason = gate.verdict(Touch::AllGpus).unwrap();
    assert!(reason.starts_with("not run: GPU state detection failed;"), "{reason}");
    assert!(gate.verdict(Touch::Driver(PciAddress::parse("0000:03:00.0").unwrap())).is_some());
    assert_eq!(gate.verdict(Touch::None), None);
}

#[test]
fn a_detection_that_answers_is_used_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let request = request(&tmp.path().join("bundle.zip"));
    let (gate, note) = detect_gate(&request, Duration::from_secs(5), |_, ignore| {
        assert!(!ignore);
        None
    });
    assert!(gate.is_none());
    assert_eq!(note, None);
}

#[test]
fn the_start_is_stamped_on_the_wall_clock_to_the_microsecond() {
    let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut options = SourceOptions::default();
    assert_eq!((options.started_realtime, options.started_kmsg), (None, None));
    let platform = Platform { kernel_log_stamp: || Some(Duration::from_micros(42)), ..PLATFORM };
    stamp_start(&mut options, &platform);
    let after = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!((before..=after).contains(&options.started_realtime.unwrap()));
    assert_eq!(options.started_kmsg, Some(Duration::from_micros(42)));
}
