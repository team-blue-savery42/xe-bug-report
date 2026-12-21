// SPDX-License-Identifier: MIT
//! The `xe-bug-report` binary: parse arguments, collect, print, exit.
//!
//! All work happens in [`real_main`], which returns the exit code; only then does `main` call
//! `std::process::exit`, so every destructor (the private temporary directories, the partial
//! archive) has run before the process ends.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use xe_bug_report::archive::zip::ZipWriter;
use xe_bug_report::bundle::collect::remove_outstanding_temp_dirs;
use xe_bug_report::bundle::manifest::json_text;
use xe_bug_report::bundle::source::{GateHandle, TraceRecording};
use xe_bug_report::bundle::summary::{
    JSON_INDENT, display_path, format_report, format_source_list, json_error, json_result,
};
use xe_bug_report::bundle::writer::{
    BACKSTOP_EXIT_CODE, BACKSTOP_GRACE, BundleRequest, default_bundle_name, remove_leftovers, spawn_backstop,
    write_bundle,
};
use xe_bug_report::cli::{self, Args, CliExit, USAGE_HINT};
use xe_bug_report::guard::Guard;
use xe_bug_report::procio::PrivateTempDir;
use xe_bug_report::procio::{find_in_path, set_tool_locations};
use xe_bug_report::redact::Rules;
use xe_bug_report::{GpuDevice, SourceOptions, config, diag, sources};

/// Process exit code of a failed run.
const EXIT_FAILURE: i32 = 1;
/// The prefix of plain-text error messages.
const ERROR_PREFIX: &str = "xe-bug-report: ";

fn main() {
    #[cfg(any(target_os = "linux", windows))]
    if let Some(arg) = std::env::args_os().nth(1) {
        use xe_bug_report::sources::level_zero::{build, info, metrics};
        #[cfg(target_os = "linux")]
        {
            use xe_bug_report::sources::linux::liveness;
            if arg == liveness::CHILD_ARG {
                level_zero_child(liveness::child_main, || !liveness::work_pending());
            }
        }
        if arg == info::CHILD_ARG {
            level_zero_child(info::child_main, || false);
        }
        if arg == metrics::CHILD_ARG {
            level_zero_child(metrics::child_main, || false);
        }
        if arg == build::CHILD_ARG {
            level_zero_child(build::child_main, || false);
        }
        if arg == xe_bug_report::sources::opencl::CHILD_ARG {
            level_zero_child(xe_bug_report::sources::opencl::child_main, || false);
        }
        if arg == xe_bug_report::sources::opencl_build::CHILD_ARG {
            level_zero_child(xe_bug_report::sources::opencl_build::child_main, || false);
        }
    }
    std::process::exit(real_main());
}

/// A Level Zero child (the Linux `--probe` fill of `sources::linux::liveness`, the enumeration of
/// `sources::level_zero::info`, the metrics check of `sources::level_zero::metrics`, the compile
/// check of `sources::level_zero::build`; also the OpenCL listing of `sources::opencl` and the
/// OpenCL compile check of `sources::opencl_build`, which load the same driver): writes its report to stdout, then ends through the normal process exit when
/// `exit_cleanly` says the driver has nothing left on the GPU (its exit handlers then stop the
/// runtime's engine batches), else at once (`_exit`, `TerminateProcess`), so a driver whose exit
/// handlers hang on a wedged GPU cannot keep it alive. The enumeration, the metrics check, the
/// compile checks and the OpenCL listing submit no work and end at once.
#[cfg(any(target_os = "linux", windows))]
fn level_zero_child(child_main: fn(&mut dyn Write) -> i32, exit_cleanly: fn() -> bool) -> ! {
    let code = child_main(&mut std::io::stdout().lock());
    if exit_cleanly() {
        std::process::exit(code)
    }
    #[cfg(unix)]
    xe_bug_report::sys::unix::exit_immediately(code);
    #[cfg(windows)]
    xe_bug_report::sys::windows::exit_immediately(code)
}

/// Writes `text` to stdout; a closed pipe is not an error worth a panic.
fn out(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Writes `text` to stderr.
fn err(text: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(text.as_bytes());
    let _ = stderr.flush();
}

/// The error report in the format the caller asked for: a pretty JSON object (for stdout) with
/// `json`, else a line for stderr. Both end with a newline.
fn error_report(json: bool, message: &str) -> String {
    if json {
        format!("{}\n", json_text(&json_error(message), JSON_INDENT))
    } else {
        format!("{ERROR_PREFIX}{message}\n")
    }
}

/// Prints `message` as the run's error and returns the exit code.
fn fail(json: bool, message: &str) -> i32 {
    if json {
        out(&error_report(true, message));
    } else {
        err(&error_report(false, message));
    }
    EXIT_FAILURE
}

/// The xpu-smi executable: the `--xpu-smi` path when it is a file (a bare name is also looked up
/// on PATH), else the default search. None when there is none; an explicit path that does not
/// exist is reported once on stderr.
fn resolve_xpu_smi(explicit: Option<&Path>) -> Option<PathBuf> {
    let found = sources::find_xpu_smi(explicit);
    let Some(path) = explicit else { return found };
    if found.is_some() {
        return found;
    }
    let on_path = path.to_str().filter(|name| !name.contains(['/', '\\'])).and_then(find_in_path);
    if on_path.is_none() {
        log::warn!("--xpu-smi {}: not an existing file; the xpu-smi sources are skipped", display_path(path));
    }
    on_path
}

/// Loads the configuration file and installs its tool locations before the first PATH lookup.
/// Its notes and the entries that point at no executable are logged as warnings.
fn apply_config() -> Result<(), String> {
    let Some(config) = config::load()? else {
        log::debug!("no configuration file");
        return Ok(());
    };
    log::debug!("configuration: {}", display_path(&config.path));
    for warning in &config.warnings {
        log::warn!("{}: {warning}", display_path(&config.path));
    }
    for (name, path) in config.locations.unusable() {
        log::warn!(
            "{}: {name} = {}: not an executable file; {name} is looked up as usual",
            display_path(&config.path),
            display_path(path)
        );
    }
    set_tool_locations(config.locations);
    Ok(())
}

/// The GPUs the OS reports; the enumeration reads sysfs (or runs a query), so it is guarded like
/// every other read.
fn enumerate_gpus() -> Vec<GpuDevice> {
    let found = Guard::new(sources::ENUMERATION_LIMIT).bounded("enumeration", sources::gpus_from_os);
    if found.is_none() {
        log::warn!("the PCI enumeration did not finish; no GPU is assumed present");
    }
    found.unwrap_or_default()
}

/// `--timeout` as an absolute deadline, extended by the `--trace` recording and the time WPR needs
/// to start and stop; None when it is disabled or too far away to represent.
fn deadline_of(args: &Args) -> Option<Instant> {
    let trace = args.trace.map_or(Duration::ZERO, |recording| recording.saturating_add(cli::TRACE_OVERHEAD));
    args.timeout.and_then(|timeout| Instant::now().checked_add(timeout.saturating_add(trace)))
}

/// The `--trace` recording, made before the collection so the collection's own work is not in it.
/// The directory holds the `.etl` until the archive is written. `--list` records nothing and still
/// shows the rows.
fn trace_for(args: &Args, output: &Path) -> (Option<PrivateTempDir>, Option<TraceRecording>) {
    match args.trace {
        None => (None, None),
        Some(_) if args.list => (None, Some(TraceRecording::default())),
        Some(duration) => record_trace(duration, output),
    }
}

#[cfg(windows)]
fn record_trace(duration: Duration, output: &Path) -> (Option<PrivateTempDir>, Option<TraceRecording>) {
    use xe_bug_report::sources::windows::trace;

    let dir = match PrivateTempDir::create("xe-bug-report-trace-") {
        Ok(dir) => dir,
        Err(error) => {
            let log = format!("not recorded: no temporary directory: {error}\n");
            return (None, Some(TraceRecording { log, file: None }));
        }
    };
    let mut recording = trace::record(duration, dir.path(), |text| err(&format!("{ERROR_PREFIX}{text}\n")));
    xe_bug_report::sources::trace::keep_oversize(&mut recording, output, trace::EXTENSION);
    (Some(dir), Some(recording))
}

#[cfg(target_os = "linux")]
fn record_trace(duration: Duration, output: &Path) -> (Option<PrivateTempDir>, Option<TraceRecording>) {
    use xe_bug_report::sources::linux::trace;

    let dir = match PrivateTempDir::create("xe-bug-report-trace-") {
        Ok(dir) => dir,
        Err(error) => {
            let log = format!("not recorded: no temporary directory: {error}\n");
            return (None, Some(TraceRecording { log, file: None }));
        }
    };
    let mut recording = trace::record(duration, dir.path(), |text| err(&format!("{ERROR_PREFIX}{text}\n")));
    xe_bug_report::sources::trace::keep_oversize(&mut recording, output, trace::EXTENSION);
    (Some(dir), Some(recording))
}

/// How long the backstop waits for its message to reach stderr before it exits anyway.
const BACKSTOP_MESSAGE_WAIT: Duration = Duration::from_secs(1);

/// Arms the backstop: `BACKSTOP_GRACE` after `deadline` it cleans up (the command output
/// directories and, with `output`, `<output>.partial`), prints a message on a throw-away thread
/// (a full stderr pipe must not keep the process alive; it waits at most one second) and exits 124.
///
/// Limits: child processes keep running after the exit (each is in its own process group and
/// there is no registry of them), and a child stuck in the kernel cannot be killed in any case.
fn start_backstop(deadline: Instant, output: Option<PathBuf>) {
    let started = spawn_backstop(deadline, BACKSTOP_GRACE, move || {
        match &output {
            Some(output) => remove_leftovers(output),
            None => remove_outstanding_temp_dirs(),
        }
        let (done, wait) = std::sync::mpsc::channel();
        let printer = std::thread::Builder::new().spawn(move || {
            err(&format!("{ERROR_PREFIX}the collection did not finish in time\n"));
            let _ = done.send(());
        });
        if printer.is_ok() {
            let _ = wait.recv_timeout(BACKSTOP_MESSAGE_WAIT);
        }
        std::process::exit(BACKSTOP_EXIT_CODE);
    });
    if started.is_err() {
        log::warn!("cannot start the backstop thread; the deadline is only checked between sources");
    }
}

/// Runs the tool and returns its exit code.
fn real_main() -> i32 {
    if let Some(parsed) = cli::parse_diff(std::env::args_os()) {
        return match parsed {
            Ok((a, b)) => match xe_bug_report::diff::diff_paths(&a, &b) {
                Ok(report) => {
                    out(&report);
                    0
                }
                Err(message) => fail(false, &message),
            },
            Err(CliExit::Help(text)) => {
                out(&text);
                0
            }
            Err(CliExit::Usage { message, .. } | CliExit::Version(message)) => {
                let code = fail(false, &message);
                err(&format!("{USAGE_HINT}\n"));
                code
            }
        };
    }
    let args = match cli::parse_args(std::env::args_os()) {
        Ok(args) => args,
        Err(CliExit::Help(text)) => {
            out(&text);
            return 0;
        }
        Err(CliExit::Version(text)) => {
            out(&format!("{text}\n"));
            return 0;
        }
        Err(CliExit::Usage { message, json }) => {
            let code = fail(json, &message);
            if !json {
                err(&format!("{USAGE_HINT}\n"));
            }
            return code;
        }
    };
    diag::init(args.verbose);
    run(&args)
}

/// Lists or collects as `args` ask and returns the exit code.
fn run(args: &Args) -> i32 {
    // Before the first filesystem probe: PATH lookups and PCI enumeration are not guarded, so a
    // stalled mount must still end in exit 124. `--list` is covered too (it has no archive).
    let deadline = deadline_of(args);
    let output = args.output.clone().unwrap_or_else(|| PathBuf::from(default_bundle_name(SystemTime::now())));
    if let Some(deadline) = deadline {
        start_backstop(deadline, (!args.list).then(|| output.clone()));
    }

    if let Err(message) = apply_config() {
        return fail(args.json, &message);
    }
    let devices = match cli::select_devices(&args.devices, enumerate_gpus()) {
        Ok(devices) => devices,
        Err(error) => return fail(args.json, &error.to_string()),
    };
    if let Err(error) = cli::check_processes(&args.pids, sources::process_exists) {
        return fail(args.json, &error.to_string());
    }
    let inspect = |path: &Path| std::fs::metadata(path).map(drop).map_err(|error| error.to_string());
    if let Err(error) = cli::check_attachments(&args.attachments, inspect) {
        return fail(args.json, &error.to_string());
    }
    // The GPU-state detection and a `--trace` recording take time, and a trace over the archive
    // limit is copied next to the output: an output that cannot be written fails before both.
    if !args.list
        && let Err(error) = ZipWriter::check_output(&output)
    {
        return fail(args.json, &error.to_string());
    }
    let (_trace_dir, trace) = trace_for(args, &output);
    let options = SourceOptions {
        profile: args.profile,
        devices,
        device_filter: !args.devices.is_empty(),
        pids: args.pids.clone(),
        probe: args.probe,
        nvm: args.nvm,
        attachments: args.attachments.clone(),
        samples: args.samples,
        since: args.since,
        xpu_smi: resolve_xpu_smi(args.xpu_smi.as_deref()),
        trace,
        gate: GateHandle::default(),
        started_kmsg: None,
        started_realtime: None,
    };

    if args.list {
        out(&format_source_list(&sources::sources(&options)));
        return 0;
    }

    let request = BundleRequest {
        output,
        options,
        rules: if args.no_redact { Rules::none() } else { Rules::default() },
        deadline,
        ignore_gpu_state: args.ignore_gpu_state,
    };
    log::debug!(
        "output: {}, redact: {}, json: {}",
        display_path(&request.output),
        !args.no_redact,
        args.json
    );

    let result = match write_bundle(&request, &sources::PLATFORM) {
        Ok(result) => result,
        Err(error) => return fail(args.json, &error.to_string()),
    };
    if args.json {
        out(&format!("{}\n", json_text(&json_result(&result, &request.output), JSON_INDENT)));
    } else {
        out(&format_report(&result, &request.output, sources::current_privilege(), args.verbose));
    }
    0
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "main_tests.rs"]
mod tests;
