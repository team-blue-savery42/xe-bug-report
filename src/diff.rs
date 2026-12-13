// SPDX-License-Identifier: MIT
//! `xe-bug-report diff <a.zip> <b.zip>`: what changed between two bundles in the entries that
//! decide how a GPU stack behaves: the kernel and its command line, the driver modules and their
//! parameters, the firmware, the GPU runtime, the packages, the operating system, the GPU
//! environment variables, the check results, and which entries only one bundle has.
//!
//! Each compared entry has a way to be compared: as `key: value` pairs, as a set of lines or words,
//! as a package list (name and version), or as a directory of one-value files. Entries the bundles
//! do not share are named as such. Only sections with a difference are printed.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use crate::archive::read::ZipReader;
use crate::units::Bytes;

/// Largest entry read for a comparison.
const ENTRY_MAX: Bytes = Bytes::mib(16);
/// Most changed lines shown per entry.
const LINES_SHOWN: usize = 40;
/// Check files whose results differ in every pair of bundles; they are not compared.
const UNSTEADY_RESULTS: &[&str] = &["timeline.txt", "system/gpu-activity.txt"];
/// Most entries named as being in one bundle only.
const ONLY_SHOWN: usize = 40;

/// How an entry is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// `key=value` or `key: value` lines; the keys listed, or every key when empty.
    Values(&'static [&'static str]),
    /// The set of non-blank lines.
    Lines,
    /// The set of words.
    Words,
    /// Package lists: name, then version (tab- or blank-separated).
    Packages,
    /// One-value files below a directory, named `<module>.<file>`.
    Tree(&'static str),
    /// `results.txt`: the result lines of each check file.
    Results,
}

/// A section of the report and its entries.
struct Section {
    title: &'static str,
    entries: &'static [(&'static str, How)],
}

const MODINFO_KEYS: &[&str] = &["filename", "version", "vermagic", "srcversion"];
const UNAME_KEYS: &[&str] = &["release", "version", "machine"];

const SECTIONS: &[Section] = &[
    Section {
        title: "kernel",
        entries: &[
            ("system/uname.txt", How::Values(UNAME_KEYS)),
            ("system/cmdline", How::Words),
            ("kernel/modinfo-xe.txt", How::Values(MODINFO_KEYS)),
            ("kernel/modinfo-i915.txt", How::Values(MODINFO_KEYS)),
            ("kernel/modprobe-config.txt", How::Lines),
        ],
    },
    Section {
        title: "module parameters",
        entries: &[
            ("kernel/xe-parameters/", How::Tree("xe")),
            ("kernel/i915-parameters/", How::Tree("i915")),
        ],
    },
    Section {
        title: "firmware",
        entries: &[("kernel/firmware.txt", How::Lines), ("system/igsc.txt", How::Lines)],
    },
    Section {
        title: "GPU runtime",
        entries: &[
            ("system/gpu-runtime.txt", How::Lines),
            ("system/icd.txt", How::Lines),
            ("packages/umd-versions.txt", How::Lines),
            ("system/wmi-display-drivers.txt", How::Lines),
        ],
    },
    Section {
        title: "packages",
        entries: &[
            ("packages/dpkg.txt", How::Packages),
            ("packages/rpm.txt", How::Packages),
            ("packages/pacman.txt", How::Packages),
        ],
    },
    Section {
        title: "operating system",
        entries: &[("system/os-release", How::Values(&[])), ("system/os.txt", How::Lines)],
    },
    Section { title: "environment", entries: &[("system/env.txt", How::Values(&[]))] },
    Section { title: "check results", entries: &[("results.txt", How::Results)] },
];

/// The entries of one bundle that a comparison needs, and the names of all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    /// Every entry name.
    pub names: Vec<String>,
    /// The text of the compared entries.
    pub files: BTreeMap<String, String>,
}

impl Contents {
    /// Whether `name` (or, ending in `/`, a directory) is in the bundle.
    fn has(&self, name: &str) -> bool {
        if name.ends_with('/') {
            self.names.iter().any(|n| n.starts_with(name))
        } else {
            self.files.contains_key(name)
        }
    }
}

/// Whether the entry `name` is read for a comparison.
fn compared(name: &str) -> bool {
    name == "manifest.json"
        || SECTIONS
            .iter()
            .flat_map(|s| s.entries)
            .any(|(entry, _)| if entry.ends_with('/') { name.starts_with(entry) } else { name == *entry })
}

/// Reads the compared entries of the bundle at `path`.
pub fn load(path: &Path) -> Result<Contents, String> {
    let mut reader = ZipReader::open(path)?;
    let names: Vec<String> = reader.entries().iter().map(|e| e.name.clone()).collect();
    if !names.iter().any(|n| n == "manifest.json") {
        return Err(format!("{}: not an xe-bug-report bundle (no manifest.json)", path.display()));
    }
    let mut files = BTreeMap::new();
    for name in names.iter().filter(|n| compared(n)) {
        if let Some(data) = reader.read(name, ENTRY_MAX)? {
            files.insert(name.clone(), String::from_utf8_lossy(&data).into_owned());
        }
    }
    Ok(Contents { names, files })
}

/// The `key: value` pairs of a text: each line split at its first `=` or `: `, whichever comes
/// first, quotes around the value removed; the first of a repeated key wins.
fn values(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let split = match (line.find('='), line.find(": ")) {
            (Some(eq), Some(colon)) => Some((eq.min(colon), if eq < colon { 1 } else { 2 })),
            (Some(eq), None) => Some((eq, 1)),
            (None, Some(colon)) => Some((colon, 2)),
            (None, None) => None,
        };
        let Some((at, width)) = split else { continue };
        let key = line[..at].trim();
        let value = line[at + width..].trim().trim_matches('"');
        if !key.is_empty() {
            out.entry(key.to_owned()).or_insert_with(|| value.to_owned());
        }
    }
    out
}

/// `name -> version` of a package list.
fn packages(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let mut fields: Vec<&str> = if line.contains('\t') {
                line.split('\t').collect()
            } else {
                line.split_whitespace().collect()
            };
            fields.retain(|f| !f.is_empty());
            Some(((*fields.first()?).to_owned(), (*fields.get(1)?).to_owned()))
        })
        .collect()
}

/// The lines of `a` missing from `b` and of `b` missing from `a`, each in its order; a repeated
/// line counts as often as it occurs. Lines are matched by `key` of each.
fn line_changes_by<'a>(
    a: &[&'a str],
    b: &[&'a str],
    key: impl Fn(&str) -> String,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let missing = |from: &[&'a str], other: &[&'a str]| {
        let mut left: BTreeMap<String, usize> = BTreeMap::new();
        for item in other {
            *left.entry(key(item)).or_default() += 1;
        }
        from.iter()
            .filter(|item| match left.get_mut(&key(item)) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    false
                }
                _ => true,
            })
            .copied()
            .collect::<Vec<_>>()
    };
    (missing(a, b), missing(b, a))
}

/// [`line_changes_by`] matching whole lines.
fn line_changes<'a>(a: &[&'a str], b: &[&'a str]) -> (Vec<&'a str>, Vec<&'a str>) {
    line_changes_by(a, b, str::to_owned)
}

/// Units after which a number is a measurement that differs from run to run.
const MEASURE_UNITS: &[&str] = &["ms", "s", "MHz", "B", "KiB", "MiB", "GiB", "%"];

/// A result line with its measurements masked: a number before a unit in [`MEASURE_UNITS`], a
/// percentage, a process id and a login session id (new for each login) become `#`, so
/// `built in 6 ms` and `built in 7 ms` match.
#[must_use]
pub fn steady(line: &str) -> String {
    let is_number = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let words: Vec<&str> = line.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).map(|w| w.trim_end_matches([',', ')', ';']));
        let previous = i.checked_sub(1).map(|p| words[p].trim_start_matches('('));
        let masked = (is_number(word) && next.is_some_and(|n| MEASURE_UNITS.contains(&n)))
            || word.strip_suffix('%').or_else(|| word.strip_suffix("%,")).is_some_and(is_number)
            || (matches!(previous, Some("pid" | "session"))
                && is_number(word.trim_end_matches([')', ',', ':'])));
        out.push(if masked { "#".to_owned() } else { (*word).to_owned() });
    }
    out.join(" ")
}

/// `  - line` and `  + line` for removed and added lines, at most [`LINES_SHOWN`] of them.
fn write_line_changes(out: &mut Vec<String>, removed: &[&str], added: &[&str]) {
    let all: Vec<String> = removed
        .iter()
        .map(|l| format!("  - {}", l.trim_end()))
        .chain(added.iter().map(|l| format!("  + {}", l.trim_end())))
        .collect();
    let total = all.len();
    out.extend(all.into_iter().take(LINES_SHOWN));
    if total > LINES_SHOWN {
        out.push(format!("  ... {} more changed lines", total - LINES_SHOWN));
    }
}

/// `  key: old -> new`, `  + key: new` and `  - key: old` for two maps.
fn write_map_changes(out: &mut Vec<String>, a: &BTreeMap<String, String>, b: &BTreeMap<String, String>) {
    let mut lines = Vec::new();
    for (key, old) in a {
        match b.get(key) {
            Some(new) if new != old => lines.push(format!("  {key}: {old} -> {new}")),
            None => lines.push(format!("  - {key}: {old}")),
            Some(_) => {}
        }
    }
    lines.extend(
        b.iter().filter(|(key, _)| !a.contains_key(*key)).map(|(key, new)| format!("  + {key}: {new}")),
    );
    let total = lines.len();
    out.extend(lines.into_iter().take(LINES_SHOWN));
    if total > LINES_SHOWN {
        out.push(format!("  ... {} more changes", total - LINES_SHOWN));
    }
}

/// The one-value files below `dir` as `<module>.<name> -> value`.
fn tree(contents: &Contents, dir: &str, module: &str) -> BTreeMap<String, String> {
    contents
        .files
        .iter()
        .filter_map(|(name, text)| {
            let file = name.strip_prefix(dir)?;
            Some((format!("{module}.{file}"), text.trim().to_owned()))
        })
        .collect()
}

/// The result lines of `results.txt` by check file.
fn results(text: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines().skip(1) {
        if line.is_empty() {
            continue;
        }
        if let Some(result) = line.strip_prefix("  ") {
            if let Some(path) = &current {
                out.entry(path.clone()).or_default().push(result.to_owned());
            }
        } else {
            current = Some(line.to_owned());
        }
    }
    out
}

/// The changes of one entry, under its name; empty when it is the same or in neither bundle.
fn entry_changes(name: &str, how: How, a: &Contents, b: &Contents) -> Vec<String> {
    let (in_a, in_b) = (a.has(name), b.has(name));
    if !in_a && !in_b {
        return Vec::new();
    }
    if in_a != in_b {
        return vec![format!("{name}: only in {}", if in_a { "a" } else { "b" })];
    }
    let text = |c: &Contents| c.files.get(name).cloned().unwrap_or_default();
    let mut out = Vec::new();
    match how {
        How::Values(keys) => {
            let pick = |c: &Contents| {
                let mut all = values(&text(c));
                if !keys.is_empty() {
                    all.retain(|key, _| keys.contains(&key.as_str()));
                }
                all
            };
            write_map_changes(&mut out, &pick(a), &pick(b));
        }
        How::Packages => write_map_changes(&mut out, &packages(&text(a)), &packages(&text(b))),
        How::Tree(module) => {
            let (mut ta, mut tb) = (tree(a, name, module), tree(b, name, module));
            let partial: Vec<String> = [("a", a), ("b", b)]
                .iter()
                .filter_map(|(side, c)| partial_reason(c, name).map(|r| format!("{side}: {r}")))
                .collect();
            if !partial.is_empty() {
                ta.retain(|key, _| tb.contains_key(key));
                tb.retain(|key, _| ta.contains_key(key));
            }
            write_map_changes(&mut out, &ta, &tb);
            if !out.is_empty() && !partial.is_empty() {
                out.push(format!(
                    "  (only the files both bundles have are compared; {})",
                    partial.join("; ")
                ));
            }
        }
        How::Lines | How::Words => {
            let (ta, tb) = (text(a), text(b));
            let split = |t: &str| -> Vec<String> {
                if how == How::Words {
                    t.split_whitespace().map(str::to_owned).collect()
                } else {
                    t.lines().filter(|l| !l.trim().is_empty()).map(str::to_owned).collect()
                }
            };
            let (la, lb) = (split(&ta), split(&tb));
            let (ra, rb): (Vec<&str>, Vec<&str>) =
                (la.iter().map(String::as_str).collect(), lb.iter().map(String::as_str).collect());
            let (removed, added) = line_changes(&ra, &rb);
            write_line_changes(&mut out, &removed, &added);
        }
        How::Results => {
            let (ra, rb) = (results(&text(a)), results(&text(b)));
            let mut paths: Vec<&String> = ra.keys().chain(rb.keys()).collect();
            paths.sort();
            paths.dedup();
            for path in paths {
                let empty = Vec::new();
                let (la, lb) = (ra.get(path).unwrap_or(&empty), rb.get(path).unwrap_or(&empty));
                let (sa, sb): (Vec<&str>, Vec<&str>) =
                    (la.iter().map(String::as_str).collect(), lb.iter().map(String::as_str).collect());
                // The timeline counts events up to the collection and the activity sample is a
                // reading of the moment: both differ in every pair of bundles.
                if UNSTEADY_RESULTS.contains(&path.as_str()) {
                    continue;
                }
                let (removed, added) = line_changes_by(&sa, &sb, steady);
                if !removed.is_empty() || !added.is_empty() {
                    out.push(format!("  {path}"));
                    let mut lines = Vec::new();
                    write_line_changes(&mut lines, &removed, &added);
                    out.extend(lines.into_iter().map(|l| format!("  {l}")));
                }
            }
        }
    }
    if out.is_empty() {
        return out;
    }
    out.insert(0, name.to_owned());
    out
}

/// Why the source `path` is incomplete in a bundle, from its manifest; None when it is complete.
fn partial_reason(contents: &Contents, path: &str) -> Option<String> {
    let doc: serde_json::Value = serde_json::from_str(contents.files.get("manifest.json")?).ok()?;
    let source = doc["sources"].as_array()?.iter().find(|s| s["path"] == path)?;
    (source["status"] == "truncated").then(|| source["reason"].as_str().unwrap_or("partial").to_owned())
}

/// `path -> status` of the manifest's sources.
fn statuses(contents: &Contents) -> BTreeMap<String, String> {
    let doc: serde_json::Value =
        contents.files.get("manifest.json").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    doc["sources"]
        .as_array()
        .map(|sources| {
            sources
                .iter()
                .filter_map(|s| Some((s["path"].as_str()?.to_owned(), s["status"].as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

/// `18 collected, 1 skipped` for the statuses of some sources.
fn status_counts<'a>(statuses: impl Iterator<Item = &'a String>) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for status in statuses {
        *counts.entry(status.as_str()).or_default() += 1;
    }
    counts.iter().map(|(status, n)| format!("{n} {status}")).collect::<Vec<_>>().join(", ")
}

/// Takes the sources of `children` below a directory source of `dirs` out of both, as one line
/// `  dir/: <its status> -> <counts below it>` (the other way round when not `forward`).
fn group_under_directories(
    dirs: &mut BTreeMap<&String, &String>,
    children: &mut BTreeMap<&String, &String>,
    forward: bool,
    out: &mut Vec<String>,
) {
    let grouped: Vec<&String> = dirs.keys().filter(|d| d.ends_with('/')).copied().collect();
    for dir in grouped {
        let below: Vec<&String> = children.keys().filter(|c| c.starts_with(dir.as_str())).copied().collect();
        if below.is_empty() {
            continue;
        }
        let counts = status_counts(below.iter().map(|c| children[c]));
        let single = dirs[dir];
        out.push(if forward {
            format!("  {dir}: {single} -> {counts}")
        } else {
            format!("  {dir}: {counts} -> {single}")
        });
        dirs.remove(dir);
        for child in below {
            children.remove(child);
        }
    }
}

/// The sources whose status differs, or that only one bundle has: `  path: skipped -> collected`,
/// `  only in b: path (collected)`. A directory one bundle recorded as a single source (say,
/// skipped) and the other as entries below it is one line: `  dir/: skipped -> 19 collected`.
fn source_changes(a: &Contents, b: &Contents) -> Vec<String> {
    let (sa, sb) = (statuses(a), statuses(b));
    let mut only_a: BTreeMap<&String, &String> = sa.iter().filter(|(p, _)| !sb.contains_key(*p)).collect();
    let mut only_b: BTreeMap<&String, &String> = sb.iter().filter(|(p, _)| !sa.contains_key(*p)).collect();
    let mut out = Vec::new();
    for (path, new) in &sb {
        if let Some(old) = sa.get(path)
            && old != new
        {
            out.push(format!("  {path}: {old} -> {new}"));
        }
    }
    group_under_directories(&mut only_a, &mut only_b, true, &mut out);
    group_under_directories(&mut only_b, &mut only_a, false, &mut out);
    out.extend(only_b.iter().map(|(path, new)| format!("  only in b: {path} ({new})")));
    out.extend(only_a.iter().map(|(path, old)| format!("  only in a: {path} ({old})")));
    out
}

/// A manifest's description line and the values compared: `(created, [(label, value)])`.
fn manifest(contents: &Contents) -> (String, Vec<(&'static str, String)>) {
    let doc: serde_json::Value =
        contents.files.get("manifest.json").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
    let text = |value: &serde_json::Value| match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => "-".to_owned(),
        other => other.to_string(),
    };
    let created = text(&doc["created"]);
    let fields = vec![
        ("xe-bug-report", text(&doc["tool"]["version"])),
        ("os", text(&doc["os"])),
        ("profile", text(&doc["profile"])),
        ("devices", text(&doc["devices"])),
        ("xpu-smi", text(&doc["xpu_smi"]["version"])),
    ];
    (created, fields)
}

/// The report comparing `a` (named `label_a`) with `b`.
#[must_use]
pub fn compare(a: &Contents, b: &Contents, label_a: &str, label_b: &str) -> String {
    let (created_a, fields_a) = manifest(a);
    let (created_b, fields_b) = manifest(b);
    let mut text = format!(
        "xe-bug-report diff: what changed from a to b in the entries that decide how the GPU stack \
         behaves.\n  a: {label_a} (created {created_a})\n  b: {label_b} (created {created_b})\n"
    );
    let mut any = false;
    let bundle: Vec<String> = fields_a
        .iter()
        .zip(&fields_b)
        .filter(|((_, va), (_, vb))| va != vb)
        .map(|((label, va), (_, vb))| format!("  {label}: {va} -> {vb}"))
        .collect();
    if !bundle.is_empty() {
        any = true;
        let _ = writeln!(text, "\n== bundle ==");
        for line in bundle {
            let _ = writeln!(text, "{line}");
        }
    }
    for section in SECTIONS {
        let lines: Vec<String> =
            section.entries.iter().flat_map(|(name, how)| entry_changes(name, *how, a, b)).collect();
        if lines.is_empty() {
            continue;
        }
        any = true;
        let _ = writeln!(text, "\n== {} ==", section.title);
        for line in lines {
            let _ = writeln!(text, "{line}");
        }
    }
    let sources = source_changes(a, b);
    if !sources.is_empty() {
        any = true;
        let _ = writeln!(text, "\n== sources ==");
        for line in sources.iter().take(ONLY_SHOWN) {
            let _ = writeln!(text, "{line}");
        }
        if sources.len() > ONLY_SHOWN {
            let _ = writeln!(text, "  ... {} more", sources.len() - ONLY_SHOWN);
        }
    }
    if !any {
        text.push_str("\nNo differences in the compared entries.\n");
    }
    text
}

/// The report for the bundles at `a` and `b`.
pub fn diff_paths(a: &Path, b: &Path) -> Result<String, String> {
    let (contents_a, contents_b) = (load(a)?, load(b)?);
    Ok(compare(&contents_a, &contents_b, &a.display().to_string(), &b.display().to_string()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "diff_tests.rs"]
mod tests;
