// SPDX-License-Identifier: MIT
//! The exact versions of the user-space GPU stack: `ocloc --version` and, for every GPU runtime
//! library the dynamic loader finds, the file its name finally resolves to.
//!
//! The package lists say what the package manager installed; this says what a process would load.
//! The two differ when a runtime was built from source, copied into `/usr/local` or `/opt`, or left
//! behind by an older package. The real file name carries the library version
//! (`libze_loader.so.1.32.0`). IGC records no version of its own in `libigc.so`; `ocloc query`
//! gives the compute runtime release and the NEO and IGC revisions where the build recorded them
//! ([`crate::sources::ocloc`]).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::bundle::source::{Keep, Produced, ReadOutcome, Reader};
use crate::procio::{ChildOutcome, ChildResult, run_child};
use crate::sources::ocloc;
use crate::units::Bytes;

use super::debugfs::collected;

/// File name prefixes of the GPU compute runtime libraries: the compiler (IGC and its front end),
/// the Level Zero driver, loader and validation layer, the memory manager and the OpenCL loader.
/// The legacy runtime (`_legacy1`, older GPU generations), the NPU driver the same loader finds,
/// the tracing layer and the SYCL and Unified Runtime libraries are listed too: each changes which
/// driver a process ends up on. So are Metrics Discovery (`libigdmd`) and the Metrics Library
/// (`libigdml`), which the runtime loads for GPU metrics.
pub const RUNTIME_LIBRARIES: &[&str] = &[
    "libigc.so",
    "libigdfcl.so",
    "libiga64.so",
    "libopencl-clang",
    "libze_intel_gpu.so",
    "libze_intel_gpu_legacy1.so",
    "libze_intel_npu.so",
    "libze_intel_vpu.so",
    "libze_loader.so",
    "libze_validation_layer.so",
    "libze_tracing_layer.so",
    "libigdrcl",
    "libigdgmm.so",
    "libOpenCL.so",
    "libsycl.so",
    "libur_loader.so",
    "libur_adapter_level_zero",
    "libpti",
    "libigdmd.so",
    "libigdml",
];

/// Largest ICD file read.
const SMALL_FILE_MAX: Bytes = Bytes::kib(4);
/// Where the OpenCL ICD loader finds the drivers.
pub const OPENCL_VENDORS_DIR: &str = "/etc/OpenCL/vendors";

/// Wall-clock limit of `ldconfig -p`.
const CHILD_TIMEOUT: Duration = Duration::from_secs(10);
/// Time the source gets: the children plus the time to start and stop them.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest `ldconfig -p` output read.
const LDCONFIG_MAX: Bytes = Bytes::mib(4);

/// Whether a library file name is one of [`RUNTIME_LIBRARIES`].
pub fn is_runtime_library(name: &str) -> bool {
    RUNTIME_LIBRARIES.iter().any(|prefix| name.starts_with(prefix))
}

/// One line of `ldconfig -p`: `\tlibze_loader.so.1 (libc6,x86-64) => /usr/lib/libze_loader.so.1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    /// The library name the loader is asked for.
    pub name: String,
    /// The tags in parentheses (`libc6,x86-64`); empty when there are none.
    pub tags: String,
    /// The path the cache maps the name to.
    pub path: String,
}

/// The entries of an `ldconfig -p` listing; the header line and anything without ` => ` are
/// skipped.
pub fn parse_ldconfig(text: &str) -> Vec<CacheEntry> {
    text.lines()
        .filter_map(|line| {
            let (left, path) = line.split_once(" => ")?;
            let left = left.trim();
            let (name, tags) = match left.split_once(" (") {
                Some((name, rest)) => (name.trim(), rest.trim_end_matches(')').trim()),
                None => (left, ""),
            };
            let path = path.trim();
            (!name.is_empty() && !path.is_empty()).then(|| CacheEntry {
                name: name.to_owned(),
                tags: tags.to_owned(),
                path: path.to_owned(),
            })
        })
        .collect()
}

/// The OpenCL ICD part of the report: each `.icd` file with the library it names and its real file.
///
/// A bare library name is looked up in the loader cache, as the ICD loader's `dlopen` would.
/// `icds` holds (file name, library line).
pub fn format_icds(
    icds: &[(String, String)],
    cache: &[CacheEntry],
    resolve: impl Fn(&Path) -> Result<PathBuf, String>,
) -> String {
    let mut text = format!("\nOpenCL drivers ({OPENCL_VENDORS_DIR}/*.icd):\n");
    if icds.is_empty() {
        text.push_str("  none\n");
    }
    for (file, library) in icds {
        let path = if library.contains('/') {
            Some(library.as_str())
        } else {
            cache
                .iter()
                .find(|entry| entry.name == *library && entry.tags.contains("x86-64"))
                .map(|entry| entry.path.as_str())
        };
        let target = path.map_or_else(
            || "(not in the loader cache)".to_owned(),
            |path| match resolve(Path::new(path)) {
                Ok(real) if real == Path::new(path) => path.to_owned(),
                Ok(real) => format!("{path} -> {}", real.display()),
                Err(error) => format!("{path} (unresolved: {error})"),
            },
        );
        let _ = writeln!(text, "  {file}: {library} => {target}");
    }
    text
}

/// The `.icd` files of `dir` (regular files only), sorted, with their first non-empty line.
fn read_icds(reader: &dyn Reader, dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut icds: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            Path::new(&entry.file_name()).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("icd"))
                && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
        .filter_map(|entry| {
            let read = reader.read(&entry.path(), SMALL_FILE_MAX, Keep::Head);
            if read.outcome != ReadOutcome::Read {
                return None;
            }
            let line = String::from_utf8_lossy(&read.data)
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())?
                .to_owned();
            Some((entry.file_name().to_string_lossy().into_owned(), line))
        })
        .collect();
    icds.sort();
    icds
}

/// The library part of the report: one line per GPU runtime entry of the loader cache, with the
/// file `resolve` says the path ends at (`Err` holds why it could not be resolved).
pub fn format_libraries(
    ldconfig: &ChildResult,
    resolve: impl Fn(&Path) -> Result<PathBuf, String>,
) -> String {
    let mut text = String::from("\nGPU runtime libraries in the loader cache (ldconfig -p):\n");
    match &ldconfig.outcome {
        ChildOutcome::Exited(0) => {}
        ChildOutcome::NotFound => {
            text.push_str("  ldconfig not installed\n");
            return text;
        }
        ChildOutcome::SpawnFailed(error) => {
            let _ = writeln!(text, "  could not start ldconfig: {error}");
            return text;
        }
        ChildOutcome::TimedOut => {
            let _ = writeln!(text, "  ldconfig did not finish within {} s", CHILD_TIMEOUT.as_secs());
            return text;
        }
        ChildOutcome::Exited(code) => {
            let _ = writeln!(text, "  ldconfig -p: exit code {code}");
            return text;
        }
    }
    let entries: Vec<CacheEntry> = parse_ldconfig(&String::from_utf8_lossy(&ldconfig.output))
        .into_iter()
        .filter(|entry| is_runtime_library(&entry.name))
        .collect();
    if entries.is_empty() {
        text.push_str("  none\n");
    }
    for entry in entries {
        let target = match resolve(Path::new(&entry.path)) {
            Ok(real) if real == Path::new(&entry.path) => "(not a link)".to_owned(),
            Ok(real) => real.to_string_lossy().into_owned(),
            Err(error) => format!("(unresolved: {error})"),
        };
        let tags = if entry.tags.is_empty() { String::new() } else { format!(" ({})", entry.tags) };
        let _ = writeln!(text, "  {}{tags} => {} -> {target}", entry.name, entry.path);
    }
    if ldconfig.truncated {
        text.push_str("  (the cache listing was cut at its size cap)\n");
    }
    text
}

/// The `system/gpu-runtime.txt` report: `ocloc --version` and its queries, the GPU runtime libraries
/// of `ldconfig_argv` (the `ldconfig -p` of `system/ldconfig.txt`) and the OpenCL ICDs.
pub fn gpu_runtime(reader: &dyn Reader, rel_path: &str, ldconfig_argv: &[String]) -> Vec<Produced> {
    let mut text = ocloc::report();
    let ldconfig = run_child(ldconfig_argv, CHILD_TIMEOUT, LDCONFIG_MAX);
    let resolve = |path: &Path| std::fs::canonicalize(path).map_err(|error| error.to_string());
    text.push_str(&format_libraries(&ldconfig, resolve));
    let cache = match ldconfig.outcome {
        ChildOutcome::Exited(0) => parse_ldconfig(&String::from_utf8_lossy(&ldconfig.output)),
        _ => Vec::new(),
    };
    text.push_str(&format_icds(&read_icds(reader, Path::new(OPENCL_VENDORS_DIR)), &cache, resolve));
    vec![collected(
        rel_path,
        text,
        format!("{}; {}; {OPENCL_VENDORS_DIR}", ocloc::via(), ldconfig_argv.join(" ")),
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "runtime_tests.rs"]
mod tests;
