// SPDX-License-Identifier: MIT
//! `system/display-session.txt`: who drives the display. The login sessions logind knows (type
//! `x11`, `wayland` or `tty`, desktop, seat, state) and, on each GPU, the process that holds DRM
//! master, which is the display server, from the `clients` file of the driver's debugfs directory.
//!
//! The collector usually runs under sudo, where the user's `XDG_SESSION_TYPE` and
//! `WAYLAND_DISPLAY` are gone, so logind is asked instead. User names and remote hosts are not
//! asked for.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crate::bundle::source::{GpuDevice, Produced, ReadOutcome, Reader};
use crate::procio::{ChildOutcome, run_child};
use crate::units::Bytes;

use super::debugfs::{DebugfsLookup, collected, find_debugfs_dir, read_head};

/// Wall-clock limit of one `loginctl` call.
const LOGINCTL_TIMEOUT: Duration = Duration::from_secs(5);
/// Time the source gets: two `loginctl` calls and a few small debugfs reads.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest `loginctl` output kept.
const LOGINCTL_MAX: Bytes = Bytes::kib(64);
/// Largest `clients` file kept.
const CLIENTS_MAX: Bytes = Bytes::kib(64);
/// Most sessions described.
const SESSIONS_MAX: usize = 32;
/// The session properties asked for: no user name, remote host or remote user.
const PROPERTIES: &[&str] =
    &["Id", "Type", "Class", "Desktop", "Seat", "TTY", "VTNr", "State", "Active", "Remote", "Service"];
/// The session classes a person logs in to; `manager` is the per-user service manager.
const PEOPLE: &[&str] = &["user", "greeter", "lock-screen"];

/// The session ids of `loginctl list-sessions --no-legend`: the first word of each line, at most
/// [`SESSIONS_MAX`], and only ids made of letters and digits.
#[must_use]
pub fn session_ids(list: &str) -> Vec<String> {
    list.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|id| id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .take(SESSIONS_MAX)
        .map(str::to_owned)
        .collect()
}

/// The sessions of `loginctl show-session <ids>`: one block of `Key=Value` lines per session,
/// blocks separated by a blank line, keeping only [`PROPERTIES`].
#[must_use]
pub fn parse_sessions(show: &str) -> Vec<Vec<(String, String)>> {
    let mut sessions = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    for line in show.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                sessions.push(std::mem::take(&mut current));
            }
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && PROPERTIES.contains(&key)
        {
            current.push((key.to_owned(), value.trim().to_owned()));
        }
    }
    if !current.is_empty() {
        sessions.push(current);
    }
    sessions
}

/// One session in a line: `session 3 on seat0 (tty1): wayland, desktop KDE, active`.
#[must_use]
pub fn session_line(props: &[(String, String)]) -> String {
    let get = |key: &str| props.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str());
    let mut line = format!("session {}", get("Id"));
    if !get("Seat").is_empty() {
        let _ = write!(line, " on {}", get("Seat"));
    }
    if !get("TTY").is_empty() {
        let _ = write!(line, " ({})", get("TTY"));
    }
    let _ = write!(line, ": {}", if get("Type").is_empty() { "unknown type" } else { get("Type") });
    if !get("Desktop").is_empty() {
        let _ = write!(line, ", desktop {}", get("Desktop"));
    }
    if !get("State").is_empty() {
        let _ = write!(line, ", {}", get("State"));
    }
    if get("Remote") == "yes" {
        line.push_str(", remote");
    }
    line
}

/// Whether a session is one a person logged in to (not the service manager's).
fn is_person(props: &[(String, String)]) -> bool {
    props.iter().any(|(k, v)| k == "Class" && PEOPLE.contains(&v.as_str()))
}

/// The `(command, pid)` of every client marked as master in a DRM `clients` file, each once (logind
/// opens the primary node for the session and holds master too). The command is
/// right-aligned and can hold spaces, so the other columns are taken from the right, as many as
/// the header names after `command`. Older kernels name the process column `pid`.
#[must_use]
pub fn drm_masters(clients: &str) -> Vec<(String, String)> {
    let mut lines = clients.lines();
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let columns: Vec<&str> = header.split_whitespace().collect();
    let (Some(master), Some(tgid)) = (
        columns.iter().position(|c| *c == "master"),
        columns.iter().position(|c| *c == "tgid" || *c == "pid"),
    ) else {
        return Vec::new();
    };
    let after = columns.len() - 1;
    lines
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let split = words.len().checked_sub(after).filter(|s| *s > 0)?;
            let field = |column: usize| words.get(split + column - 1).copied();
            (field(master)? == "y").then(|| (words[..split].join(" "), field(tgid).unwrap_or("?").to_owned()))
        })
        .fold(Vec::new(), |mut found, master| {
            if !found.contains(&master) {
                found.push(master);
            }
            found
        })
}

/// The output of one `loginctl` call, or the reason it gave none.
fn loginctl(argv: &[&str]) -> Result<String, String> {
    let argv: Vec<String> = argv.iter().map(|a| (*a).to_owned()).collect();
    let result = run_child(&argv, LOGINCTL_TIMEOUT, LOGINCTL_MAX);
    let output = String::from_utf8_lossy(&result.output).into_owned();
    let first = || output.lines().next().unwrap_or("no output").to_owned();
    match result.outcome {
        ChildOutcome::Exited(0) => Ok(output),
        ChildOutcome::Exited(code) => Err(format!("loginctl failed ({code}): {}", first())),
        ChildOutcome::TimedOut => Err(format!("loginctl did not finish in {} s", LOGINCTL_TIMEOUT.as_secs())),
        ChildOutcome::NotFound => Err("loginctl is not installed".to_owned()),
        ChildOutcome::SpawnFailed(error) => Err(format!("loginctl did not start: {error}")),
    }
}

/// The sessions part: the `result:` lines and the details.
fn sessions(results: &mut Vec<String>, details: &mut String) {
    let show = loginctl(&["loginctl", "list-sessions", "--no-legend"]).and_then(|list| {
        let ids = session_ids(&list);
        if ids.is_empty() {
            return Ok(String::new());
        }
        let mut argv = vec!["loginctl", "show-session"];
        argv.extend(ids.iter().map(String::as_str));
        for property in PROPERTIES {
            argv.extend(["-p", property]);
        }
        loginctl(&argv)
    });
    let _ = writeln!(details, "[sessions] loginctl show-session");
    match show {
        Ok(show) => {
            let all = parse_sessions(&show);
            let people: Vec<&Vec<(String, String)>> = all.iter().filter(|s| is_person(s)).collect();
            if people.is_empty() {
                results.push("no login session".to_owned());
            }
            results.extend(people.iter().map(|s| session_line(s)));
            for session in &all {
                for (key, value) in session {
                    let _ = writeln!(details, "{key}={value}");
                }
                details.push('\n');
            }
            if all.is_empty() {
                details.push_str("(none)\n\n");
            }
        }
        Err(reason) => {
            let _ = writeln!(details, "{reason}\n");
            results.push(reason);
        }
    }
}

/// The DRM master part for each device: the `result:` lines and the `clients` files.
fn masters(
    reader: &dyn Reader,
    dri_root: &Path,
    devices: &[GpuDevice],
    results: &mut Vec<String>,
    details: &mut String,
) {
    for device in devices {
        let bdf = device.bdf;
        let dir = match find_debugfs_dir(reader, dri_root, &bdf) {
            DebugfsLookup::Found(dir) => dir,
            DebugfsLookup::NotFound => {
                results.push(format!("{bdf}: no debugfs directory for the device"));
                continue;
            }
            DebugfsLookup::Error(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                results.push("DRM master: needs root (debugfs)".to_owned());
                return;
            }
            DebugfsLookup::Error(e) => {
                results.push(format!("DRM master: {} cannot be listed: {e}", dri_root.display()));
                return;
            }
        };
        let path = dir.join("clients");
        let read = read_head(reader, &path, CLIENTS_MAX);
        let text = String::from_utf8_lossy(&read.data);
        match read.outcome {
            ReadOutcome::Read => {
                let found = drm_masters(&text);
                if found.is_empty() {
                    results.push(format!("{bdf}: no DRM master"));
                }
                results.extend(
                    found.iter().map(|(command, pid)| format!("{bdf}: DRM master {command} (pid {pid})")),
                );
                let _ = writeln!(details, "[{bdf}] {}", path.display());
                details.push_str(&text);
                if read.truncated {
                    let _ = writeln!(details, "(cut at {})", CLIENTS_MAX.human());
                }
                details.push('\n');
            }
            ReadOutcome::Denied => results.push(format!("{bdf}: DRM master: needs root (debugfs)")),
            ReadOutcome::Missing => {
                results.push(format!("{bdf}: DRM master: the driver has no clients file"));
            }
            ReadOutcome::Failed => results.push(format!("{bdf}: DRM master: {}", read.error)),
        }
    }
}

/// The `system/display-session.txt` source.
#[must_use]
pub fn display_session(
    reader: &dyn Reader,
    dri_root: &Path,
    devices: &[GpuDevice],
    rel_path: &str,
) -> Vec<Produced> {
    let mut results = Vec::new();
    let mut details = String::new();
    sessions(&mut results, &mut details);
    masters(reader, dri_root, devices, &mut results, &mut details);
    let mut text =
        "Display session: the login sessions logind knows (loginctl), and on each GPU the process \
                    that holds DRM master, which is the display server (debugfs clients). User names are \
                    not recorded.\n\n"
            .to_owned();
    for line in results {
        let _ = writeln!(text, "result: {line}");
    }
    text.push('\n');
    text.push_str(&details);
    vec![collected(rel_path, text, "loginctl; debugfs dri/<n>/clients")]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "session_tests.rs"]
mod tests;
