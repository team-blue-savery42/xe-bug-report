// SPDX-License-Identifier: MIT
//! Where each installed GPU-related package came from.
//!
//! That is the repository pacman, apt or dnf took it from, or none at all (AUR or local builds on
//! Arch). The package lists give names and versions; the same version string is built differently by
//! different repositories (an x86-64-v3 rebuild, a vendor PPA, a distribution backport), so a
//! report needs the origin as well. Every query here reads local package databases only: no
//! network access, no metadata refresh.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::time::Duration;

use crate::bundle::source::Produced;
use crate::procio::{ChildOutcome, ChildResult, run_child};
use crate::units::Bytes;

use super::debugfs::{collected, skipped};
use super::packages::PKG_KEEP;

/// Wall-clock limit of each package-manager query.
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);
/// Time a source gets: its queries plus starting and stopping them.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(70);
/// Largest output read from one query (`pacman -Sl` lists every package of every repository).
const OUTPUT_MAX: Bytes = Bytes::mib(8);
/// Most package names passed to one `apt-cache policy`.
const APT_NAMES_MAX: usize = 300;

/// Whether a package name is GPU-related, by [`PKG_KEEP`].
#[must_use]
pub fn is_gpu_package(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    PKG_KEEP.iter().any(|keep| lower.contains(keep))
}

/// The output of a finished query, or a line that says why there is none.
fn output_or_reason(argv: &str, result: &ChildResult) -> Result<String, String> {
    match &result.outcome {
        ChildOutcome::Exited(0) => Ok(String::from_utf8_lossy(&result.output).into_owned()),
        ChildOutcome::Exited(code) => {
            let output = String::from_utf8_lossy(&result.output);
            let first = output
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map_or_else(String::new, |line| format!(": {line}"));
            Err(format!("{argv}: exit code {code}{first}"))
        }
        ChildOutcome::TimedOut => Err(format!("{argv}: did not finish within {} s", CHILD_TIMEOUT.as_secs())),
        ChildOutcome::NotFound => Err(format!("{argv}: not installed")),
        ChildOutcome::SpawnFailed(error) => Err(format!("{argv}: could not start: {error}")),
    }
}

fn run(argv: &[&str]) -> ChildResult {
    let argv: Vec<String> = argv.iter().copied().map(str::to_owned).collect();
    run_child(&argv, CHILD_TIMEOUT, OUTPUT_MAX)
}

/// Appends `lines`, one per line, `(none)` when there are none, or the reason there are none.
fn push_section(text: &mut String, lines: Result<Vec<String>, String>) {
    match lines {
        Ok(lines) if lines.is_empty() => text.push_str("(none)\n"),
        Ok(lines) => lines.iter().for_each(|line| {
            let _ = writeln!(text, "{line}");
        }),
        Err(reason) => {
            let _ = writeln!(text, "{reason}");
        }
    }
}

/// The lines of `pacman -Sl` for installed GPU-related packages, in repository order.
///
/// pacman takes a package from the first repository in `pacman.conf` that has it, so the first line
/// of a name is the repository it was installed from. A version after `installed:` means the
/// installed build differs from what that repository carries now.
#[must_use]
pub fn pacman_sync_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (Some(repo), Some(name), Some(version)) = (fields.next(), fields.next(), fields.next())
            else {
                return None;
            };
            let status = fields.collect::<Vec<_>>().join(" ");
            (status.starts_with("[installed") && is_gpu_package(name))
                .then(|| format!("{repo}\t{name}\t{version}\t{status}"))
        })
        .collect()
}

/// The GPU-related lines of `pacman -Qm` (`name version`).
///
/// These are the packages no configured repository provides, such as AUR builds.
pub fn pacman_foreign_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.split_whitespace().next().is_some_and(is_gpu_package))
        .map(str::to_owned)
        .collect()
}

/// `packages/pacman-origin.txt`: the repository of each installed GPU-related package.
///
/// The packages no repository provides (AUR or local builds) follow.
#[must_use]
pub fn pacman_origin(rel_path: &str) -> Vec<Produced> {
    let mut text = String::from(
        "# Repository of each installed GPU-related package (pacman -Sl). A package listed under more \
         than one repository was installed from the first; `installed: <version>` means the installed \
         build is not the one that repository carries now.\n",
    );
    push_section(
        &mut text,
        output_or_reason("pacman -Sl", &run(&["pacman", "-Sl"])).map(|out| pacman_sync_lines(&out)),
    );
    text.push_str(
        "\n# Installed GPU-related packages that no configured repository provides (pacman -Qm): AUR or \
         local builds.\n",
    );
    let foreign = run(&["pacman", "-Qm"]);
    // `pacman -Qm` exits 1, printing nothing, when no package at all is foreign.
    let foreign = if matches!(foreign.outcome, ChildOutcome::Exited(1)) && foreign.output.is_empty() {
        Ok(Vec::new())
    } else {
        output_or_reason("pacman -Qm", &foreign).map(|out| pacman_foreign_lines(&out))
    };
    push_section(&mut text, foreign);
    vec![collected(rel_path, text, "pacman -Sl; pacman -Qm")]
}

/// The installed GPU-related package names of `dpkg-query -W -f '${Package}\t${db:Status-Abbrev}\n'`.
pub fn dpkg_installed_gpu_packages(text: &str) -> Vec<String> {
    let names: BTreeSet<&str> = text
        .lines()
        .filter_map(|line| {
            let (name, status) = line.split_once('\t')?;
            (status.starts_with("ii") && is_gpu_package(name)).then_some(name)
        })
        .collect();
    names.into_iter().map(str::to_owned).collect()
}

/// Indentation of the repository lines under a version in `apt-cache policy` output.
const APT_REPOSITORY_INDENT: usize = 8;

/// The part of `apt-cache policy` output that says where each installed package came from.
///
/// That is the package line, `Installed:` and `Candidate:`, and the version table entry marked
/// `***` (the installed version) with the repository lines under it. Other versions are dropped.
#[must_use]
pub fn apt_policy_origins(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_installed_entry = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent == 0 && line.ends_with(':') {
            in_installed_entry = false;
            out.push(line.to_owned());
        } else if trimmed.starts_with("Installed:") || trimmed.starts_with("Candidate:") {
            out.push(line.to_owned());
        } else if trimmed.starts_with("*** ") {
            in_installed_entry = true;
            out.push(line.to_owned());
        } else if trimmed.starts_with("Version table:") {
            in_installed_entry = false;
        } else if in_installed_entry
            && indent >= APT_REPOSITORY_INDENT
            && trimmed.split_whitespace().next().is_some_and(|priority| priority.parse::<i64>().is_ok())
        {
            out.push(line.to_owned());
        } else if indent < APT_REPOSITORY_INDENT {
            // Another version of the table: its repository lines are not the installed one's.
            in_installed_entry = false;
        }
    }
    out
}

/// `packages/apt-origin.txt`: `apt-cache policy` for the installed GPU-related packages.
///
/// The output is cut to the installed version and the repositories that carry it
/// (`/var/lib/dpkg/status` alone means a locally installed `.deb`).
pub fn apt_origin(rel_path: &str) -> Vec<Produced> {
    let installed = match output_or_reason(
        "dpkg-query",
        &run(&["dpkg-query", "-W", "-f=${Package}\\t${db:Status-Abbrev}\\n"]),
    ) {
        Ok(output) => dpkg_installed_gpu_packages(&output),
        Err(reason) => return vec![skipped(rel_path, reason)],
    };
    if installed.is_empty() {
        return vec![skipped(rel_path, "no GPU-related package is installed")];
    }
    let mut argv = vec!["apt-cache", "policy"];
    argv.extend(installed.iter().take(APT_NAMES_MAX).map(String::as_str));
    let mut text = String::from(
        "# Installed version of each GPU-related package and the repositories that carry it \
         (apt-cache policy). A version whose only line is /var/lib/dpkg/status was installed from a \
         local .deb or from a repository that is no longer configured.\n",
    );
    push_section(
        &mut text,
        output_or_reason("apt-cache policy", &run(&argv)).map(|out| apt_policy_origins(&out)),
    );
    if installed.len() > APT_NAMES_MAX {
        let _ = writeln!(text, "({} more packages not queried)", installed.len() - APT_NAMES_MAX);
    }
    vec![collected(rel_path, text, "apt-cache policy <installed GPU-related packages>")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "origin_tests.rs"]
mod tests;
