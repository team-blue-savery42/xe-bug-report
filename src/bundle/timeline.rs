// SPDX-License-Identifier: MIT
//! `timeline.txt`: the GPU events the bundle holds, oldest first, in UTC, each naming the entry and
//! line it came from. It is derived in the writer from the entries as they are archived (after
//! redaction), like `results.txt`, so it reads nothing from the host.
//!
//! The kernel log from the journal carries the wall-clock time on each line. Read from `/dev/kmsg`
//! it carries only the printk stamp, which stops while the host is suspended; those lines are
//! mapped with `system/clocks.txt`: wall = realtime − (monotonic − stamp), exact after the last
//! resume, and before it exact only when the boot had one suspend and the log shows where it
//! ended. Other lines before a resume are marked `~` (up to the time suspended too late).
//!
//! `kernel/kmsg-during.txt` holds the kernel messages logged while the collection ran, in either
//! form. Its lines that `kernel/kmsg.txt` has too (the same stamp and text) are not repeated.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

/// The archive entry of the timeline.
pub const TIMELINE_NAME: &str = "timeline.txt";
/// The kernel log of the current boot.
const KMSG: &str = "kernel/kmsg.txt";
/// The kernel messages logged while the collection ran: the same lines as [`KMSG`] where they
/// overlap.
const KMSG_DURING: &str = "kernel/kmsg-during.txt";
/// Most events written: the first [`HEAD_EVENTS`] and the rest from the end.
const EVENTS_MAX: usize = 2000;
/// Events kept from the start when there are more than [`EVENTS_MAX`].
const HEAD_EVENTS: usize = 200;
/// Most events taken from one entry.
const PER_ENTRY_MAX: usize = 10_000;
/// Longest event text, in characters.
const TEXT_MAX: usize = 160;
/// Lines of a dump's header searched for its capture time.
const DUMP_HEADER_LINES: usize = 64;
/// Microseconds per second.
const MICROS: i64 = 1_000_000;

/// What an event is; GPU errors are counted in the `results.txt` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A kernel GPU error, warning, reset or hang, a device coredump or a TDR.
    GpuError,
    /// A user-space crash.
    Crash,
    /// A boot, suspend, resume, driver or firmware load, or the collection itself.
    Milestone,
}

/// One line of the timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Microseconds since the Unix epoch, UTC.
    pub micros: i64,
    /// The time was mapped from the boot clock across a suspend and may be early.
    pub approx: bool,
    pub kind: Kind,
    pub text: String,
    /// `entry:line`.
    pub origin: String,
}

/// A kernel line with its printk stamp only, waiting for the clocks.
#[derive(Debug, Clone)]
struct Pending {
    /// Microseconds since boot, without the time suspended.
    stamp: u64,
    kind: Kind,
    text: String,
    origin: String,
}

/// The values of `system/clocks.txt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clocks {
    /// Microseconds since the epoch.
    pub realtime: Option<i64>,
    /// Microseconds since boot without the time suspended.
    pub monotonic: Option<u64>,
    /// Microseconds since boot with the time suspended.
    pub boottime: Option<u64>,
    pub suspends: Option<u32>,
    /// `+hh:mm`.
    pub offset: Option<String>,
}

/// The timeline being gathered.
#[derive(Debug, Default)]
pub struct Timeline {
    #[cfg(target_os = "linux")]
    scope: crate::sources::linux::extract::Scope,
    clocks: Clocks,
    events: Vec<Event>,
    pending: Vec<Pending>,
    /// Printk stamps of `PM: suspend exit` in a log without wall-clock times.
    resumes: Vec<u64>,
    /// The stamp and text of every event of [`KMSG`], so that [`KMSG_DURING`] does not repeat it.
    seen: HashSet<(u64, String)>,
    /// The last event of [`KMSG`] with its stamp, for the repeat check of [`KMSG_DURING`].
    last_kmsg: Option<(String, u64)>,
    /// Entries whose events were cut at [`PER_ENTRY_MAX`].
    cut: Vec<String>,
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Microseconds since the epoch of `YYYY-MM-DDTHH:MM:SS[.fraction](Z|±HH:MM|±HHMM)`; a date
/// without a zone is not accepted.
#[must_use]
pub fn parse_utc(text: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    if text.len() < 20 || text.as_bytes()[10] != b'T' {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if [4, 7].iter().any(|&i| text.as_bytes()[i] != b'-')
        || [13, 16].iter().any(|&i| text.as_bytes()[i] != b':')
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = &text[19..];
    let mut micros = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let padded = format!("{:0<6}", &fraction[..digits.min(6)]);
        micros = padded.parse::<i64>().ok()?;
        rest = &fraction[digits..];
    }
    let offset = if rest == "Z" {
        0
    } else {
        let sign = match rest.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let zone = rest[1..].replace(':', "");
        if zone.len() != 4 || !zone.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        sign * (zone[..2].parse::<i64>().ok()? * 3600 + zone[2..].parse::<i64>().ok()? * 60)
    };
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds * MICROS + micros)
}

/// Microseconds of a decimal `seconds.fraction` (a fraction of up to 9 digits).
fn decimal_micros(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let micros = format!("{:0<6}", &fraction[..fraction.len().min(6)]).parse::<i64>().ok()?;
    whole.parse::<i64>().ok()?.checked_mul(MICROS)?.checked_add(micros)
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of an event time.
fn format_time(micros: i64) -> String {
    let time = if micros >= 0 {
        UNIX_EPOCH + std::time::Duration::from_micros(micros.unsigned_abs())
    } else {
        UNIX_EPOCH - std::time::Duration::from_micros(micros.unsigned_abs())
    };
    crate::timefmt::utc_iso8601_millis(time)
}

/// The time of an event relative to the collection start: `0`, `-12s`, `-3m05s`, `-7h44m`,
/// `-1d18h`, or `+` for an event during the collection.
#[must_use]
pub fn relative(delta_micros: i64) -> String {
    let seconds = delta_micros.unsigned_abs() / 1_000_000;
    if seconds == 0 {
        return "0".to_owned();
    }
    let sign = if delta_micros < 0 { '-' } else { '+' };
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match seconds {
        86_400.. => format!("{sign}{days}d{hours}h"),
        3600.. => format!("{sign}{}h{minutes:02}m", seconds / 3600),
        60.. => format!("{sign}{}m{:02}s", seconds / 60, seconds % 60),
        _ => format!("{sign}{seconds}s"),
    }
}

/// `text` cut at [`TEXT_MAX`] characters.
fn cut(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= TEXT_MAX {
        text.to_owned()
    } else {
        format!("{}...", text.chars().take(TEXT_MAX - 3).collect::<String>())
    }
}

/// The printk stamp in microseconds, the wall-clock time when the line has one, and the message, of
/// a kernel log line `[  12.345678] [2026-...Z ]message`.
#[must_use]
pub fn parse_kernel_line(line: &str) -> Option<(u64, Option<i64>, &str)> {
    let (stamp, rest) = line.strip_prefix('[')?.split_once(']')?;
    let stamp = u64::try_from(decimal_micros(stamp.trim())?).ok()?;
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    match rest.split_once(' ') {
        Some((first, message)) if let Some(wall) = parse_utc(first) => Some((stamp, Some(wall), message)),
        _ if rest == "-" || rest.starts_with("- ") => Some((stamp, None, rest.get(2..).unwrap_or(""))),
        _ => Some((stamp, None, rest)),
    }
}

/// The kernel milestones kept whatever device they are about: `(marker, text prefix)`.
const MILESTONES: &[(&str, &str)] = &[
    ("Linux version ", "boot: "),
    ("PM: suspend entry", ""),
    ("PM: suspend exit", ""),
    ("PM: hibernation entry", ""),
    ("PM: hibernation exit", ""),
];

/// Lines inside a kernel report that the extract keeps for context but that say nothing on their
/// own: the stack and module list, and the user-mode registers (code segment 0x33, or 0x23 for a
/// 32-bit task). The report's first line and its kernel `RIP: 0010:` are kept.
const REPORT_BODY: &[&str] = &["Call Trace:", "Modules linked in:", "RIP: 0033:", "RIP: 0023:"];
/// A kernel event repeating the previous one within this many microseconds is the same report
/// printed twice (the kernel repeats its `RIP:` line after the trace).
const REPEAT_WITHIN: u64 = 1_000_000;

impl Timeline {
    /// A timeline whose kernel lines count as GPU lines when they name one of `addresses` (or a GPU
    /// driver, DRM or GPU firmware).
    #[must_use]
    pub fn new(addresses: &[String]) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = addresses;
        Self {
            #[cfg(target_os = "linux")]
            scope: crate::sources::linux::extract::Scope::new(addresses),
            ..Self::default()
        }
    }

    /// What a kernel message is to the timeline, with the text to show; None when it is not kept.
    // Only Linux builds have the extract's matchers, which need the scope.
    #[cfg_attr(not(target_os = "linux"), allow(clippy::unused_self))]
    fn kernel_event(&self, message: &str) -> Option<(Kind, String)> {
        if REPORT_BODY.iter().any(|body| message.starts_with(body)) {
            return None;
        }
        if let Some((marker, prefix)) = MILESTONES.iter().find(|(marker, _)| message.starts_with(marker)) {
            let text = if prefix.is_empty() {
                message.to_owned()
            } else {
                format!("{prefix}{}", &message[marker.len()..])
            };
            return Some((Kind::Milestone, text));
        }
        let lower = message.to_ascii_lowercase();
        if lower.contains("coredump")
            && (lower.contains("xe ") || lower.contains("i915") || lower.contains("[drm]"))
        {
            return Some((Kind::GpuError, message.to_owned()));
        }
        if (lower.contains("[drm] initialized xe") || lower.contains("[drm] initialized i915"))
            || (lower.contains("initialized") && lower.contains("[drm]") && lower.contains(" on minor "))
        {
            return Some((Kind::Milestone, message.to_owned()));
        }
        #[cfg(target_os = "linux")]
        {
            use crate::sources::linux::extract::{is_error_line, is_firmware_line};
            if is_error_line(message, &self.scope) {
                return Some((Kind::GpuError, message.to_owned()));
            }
            if is_firmware_line(message, &self.scope) {
                return Some((Kind::Milestone, message.to_owned()));
            }
        }
        None
    }

    /// Adds an event, unless its entry already gave [`PER_ENTRY_MAX`].
    fn push(&mut self, path: &str, taken: &mut usize, event: Event) {
        if *taken >= PER_ENTRY_MAX {
            if !self.cut.iter().any(|p| p == path) {
                self.cut.push(path.to_owned());
            }
            return;
        }
        *taken += 1;
        self.events.push(event);
    }

    /// Takes the events of one archived entry.
    pub fn observe(&mut self, path: &str, data: &[u8]) {
        let Ok(text) = std::str::from_utf8(data) else { return };
        match path {
            "system/clocks.txt" => self.clocks = parse_clocks(text),
            KMSG | KMSG_DURING | "kernel/kmsg-prev-boot.txt" => self.observe_kernel_log(path, text),
            "tools/coredumpctl.txt" => self.observe_crashes(path, text),
            _ if path.starts_with("dumps/")
                && path.contains("/devcoredump-")
                && !path.ends_with("-index.txt") =>
            {
                self.observe_dump(path, text);
            }
            _ if path.starts_with("dumps/") && path.ends_with("/i915-error-state.txt") => {
                self.observe_dump(path, text);
            }
            _ => self.observe_windows(path, text),
        }
    }

    fn observe_kernel_log(&mut self, path: &str, text: &str) {
        let mut taken = 0;
        let mut last: Option<(i64, usize)> = None;
        // The run's log continues `kernel/kmsg.txt`: a line repeated across the start counts as one.
        let mut previous = if path == KMSG_DURING { self.last_kmsg.take() } else { None };
        for (index, line) in text.lines().enumerate() {
            let Some((stamp, wall, message)) = parse_kernel_line(line) else { continue };
            if let Some(micros) = wall {
                last = Some((micros, index));
            }
            if wall.is_none() && message.starts_with("PM: suspend exit") {
                self.resumes.push(stamp);
            }
            let Some((kind, shown)) = self.kernel_event(message) else { continue };
            if previous
                .as_ref()
                .is_some_and(|(text, at)| *text == shown && stamp.abs_diff(*at) < REPEAT_WITHIN)
            {
                continue;
            }
            previous = Some((shown.clone(), stamp));
            // Both rely on the table order: `kernel/kmsg.txt` is archived before the run's log.
            if path == KMSG_DURING && self.seen.contains(&(stamp, shown.clone())) {
                continue;
            }
            // Only an event that is shown can hide the same one in the run's log.
            if path == KMSG && taken < PER_ENTRY_MAX {
                self.seen.insert((stamp, shown.clone()));
            }
            let origin = format!("{path}:{}", index + 1);
            match wall {
                Some(micros) => self.push(
                    path,
                    &mut taken,
                    Event { micros, approx: false, kind, text: cut(&shown), origin },
                ),
                // Only this boot's log can come from /dev/kmsg; the previous boot's is the journal's.
                None if path != "kernel/kmsg-prev-boot.txt" && taken < PER_ENTRY_MAX => {
                    taken += 1;
                    self.pending.push(Pending { stamp, kind, text: cut(&shown), origin });
                }
                None => {}
            }
        }
        if path == KMSG {
            self.last_kmsg = previous;
        }
        // When the previous boot ended: its last line, whatever it says.
        if path == "kernel/kmsg-prev-boot.txt"
            && let Some((micros, index)) = last
        {
            let text = "previous boot: last kernel line".to_owned();
            let origin = format!("{path}:{}", index + 1);
            self.push(path, &mut taken, Event { micros, approx: false, kind: Kind::Milestone, text, origin });
        }
    }

    /// A device coredump (`Snapshot time:`, `Reason:`) or an i915 error state (`Time: S s U us`).
    fn observe_dump(&mut self, path: &str, text: &str) {
        let mut when = None;
        let mut reason = None;
        for (index, line) in text.lines().take(DUMP_HEADER_LINES).enumerate() {
            if let Some(value) = line.strip_prefix("Snapshot time:").map(str::trim) {
                when = decimal_micros(value).or_else(|| parse_utc(value)).map(|t| (t, index));
            } else if let Some(value) = line.strip_prefix("Time:").map(str::trim)
                && let Some((seconds, rest)) = value.split_once(" s ")
            {
                let micros = rest.trim_end_matches(" us").trim().parse::<i64>().ok();
                when = seconds.parse::<i64>().ok().zip(micros).map(|(s, us)| (s * MICROS + us, index));
            } else if let Some(value) = line.strip_prefix("Reason:") {
                reason = Some(value.trim().to_owned());
            }
        }
        let kind =
            if path.ends_with("i915-error-state.txt") { "i915 error state" } else { "device coredump" };
        let text = reason.map_or_else(|| format!("{kind} captured"), |r| format!("{kind} captured: {r}"));
        if let Some((micros, index)) = when {
            let mut taken = 0;
            let origin = format!("{path}:{}", index + 1);
            self.push(
                path,
                &mut taken,
                Event { micros, approx: false, kind: Kind::GpuError, text: cut(&text), origin },
            );
        }
    }

    /// `coredumpctl list` rows run with `TZ=UTC`: `Sat 2026-12-12 15:01:39 UTC <pid> <uid> <gid>
    /// <signal> <corefile> <exe> <size>`.
    fn observe_crashes(&mut self, path: &str, text: &str) {
        let mut taken = 0;
        for (index, line) in text.lines().enumerate() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.len() < 11 || words[3] != "UTC" {
                continue;
            }
            let Some(micros) = parse_utc(&format!("{}T{}Z", words[1], words[2])) else { continue };
            let text = format!("crash: {} {} (pid {})", words[9], words[7], words[4]);
            let origin = format!("{path}:{}", index + 1);
            self.push(
                path,
                &mut taken,
                Event { micros, approx: false, kind: Kind::Crash, text: cut(&text), origin },
            );
        }
    }

    /// Windows entries; see [`windows_events`].
    fn observe_windows(&mut self, path: &str, text: &str) {
        let mut taken = 0;
        let offset = self.clocks.offset.as_deref().and_then(offset_seconds);
        for event in windows_events(path, text, offset) {
            self.push(path, &mut taken, event);
        }
    }

    /// Maps the lines with a printk stamp only, and says how in the returned notes.
    fn resolve_pending(&mut self) -> Vec<String> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let count = self.pending.len();
        let mut entries: Vec<(String, usize)> = Vec::new();
        for pending in &self.pending {
            let entry = pending.origin.rsplit_once(':').map_or(pending.origin.as_str(), |(entry, _)| entry);
            match entries.iter_mut().find(|(name, _)| name == entry) {
                Some((_, lines)) => *lines += 1,
                None => entries.push((entry.to_owned(), 1)),
            }
        }
        let (Some(realtime), Some(monotonic)) = (self.clocks.realtime, self.clocks.monotonic) else {
            return vec![format!(
                "{count} kernel lines have the printk stamp only and system/clocks.txt is missing: they are left out"
            )];
        };
        let suspended = self.clocks.boottime.map_or(0, |b| b.saturating_sub(monotonic));
        let one_known_resume = self.clocks.suspends == Some(1) && self.resumes.len() == 1;
        let last_resume = self.resumes.iter().copied().max();
        let mut approximate = 0;
        for pending in std::mem::take(&mut self.pending) {
            let back = i64::try_from(monotonic.saturating_sub(pending.stamp)).unwrap_or(i64::MAX);
            let mut micros = realtime.saturating_sub(back);
            let mut approx = false;
            if suspended >= 1_000_000 && last_resume.is_none_or(|resume| pending.stamp < resume) {
                if one_known_resume {
                    micros = micros.saturating_sub(i64::try_from(suspended).unwrap_or(0));
                } else {
                    approx = true;
                    approximate += 1;
                }
            }
            self.events.push(Event {
                micros,
                approx,
                kind: pending.kind,
                text: pending.text,
                origin: pending.origin,
            });
        }
        let mut notes: Vec<String> = entries
            .iter()
            .map(|(entry, lines)| {
                format!(
                    "{entry} has printk stamps only (read from /dev/kmsg); its {lines} lines are mapped with system/clocks.txt"
                )
            })
            .collect();
        if approximate > 0 {
            notes.push(format!(
                "{approximate} of them are from before a resume and marked ~: they may be up to {} s too late",
                suspended / 1_000_000
            ));
        }
        notes
    }

    /// The text of `timeline.txt` and the `results.txt` line, with the collection started at
    /// `started`.
    #[must_use]
    pub fn finish(mut self, started: SystemTime) -> (String, String) {
        let start = started
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
        let mut notes = self.resolve_pending();
        notes.extend(
            self.cut.iter().map(|path| format!("{path}: only its first {PER_ENTRY_MAX} events are used")),
        );
        self.events.push(Event {
            micros: start,
            approx: false,
            kind: Kind::Milestone,
            text: "collection started".to_owned(),
            origin: "manifest.json".to_owned(),
        });
        self.events.sort_by_key(|e| e.micros);
        let total = self.events.len();
        let errors: Vec<&Event> = self.events.iter().filter(|e| e.kind == Kind::GpuError).collect();
        let result = match (errors.first(), errors.last()) {
            (Some(first), Some(last)) => format!(
                "{total} events, {} GPU errors; first {} ({}), last {}",
                errors.len(),
                format_time(first.micros),
                relative(first.micros - start),
                relative(last.micros - start)
            ),
            _ => format!("{total} events, no GPU error"),
        };
        let mut text = format!(
            "Timeline: the GPU events of this bundle, oldest first, in UTC{}; each line names the entry and \
             line it came from. The second column is the time before (-) or after (+) the collection \
             started. A time marked ~ was mapped from the kernel's boot clock across a suspend.\n",
            self.clocks.offset.as_ref().map_or_else(String::new, |o| format!(" (local offset {o})"))
        );
        for note in &notes {
            let _ = writeln!(text, "# {note}");
        }
        text.push('\n');
        let shown: Vec<(usize, &Event)> = self.events.iter().enumerate().collect();
        for (index, event) in &shown {
            if total > EVENTS_MAX && *index >= HEAD_EVENTS && *index < total - (EVENTS_MAX - HEAD_EVENTS) {
                if *index == HEAD_EVENTS {
                    let _ = writeln!(text, "... {} events left out ...", total - EVENTS_MAX);
                }
                continue;
            }
            let mark = if event.approx { "~" } else { " " };
            let _ = writeln!(
                text,
                "{mark}{}  {:>7}  {}  ({})",
                format_time(event.micros),
                relative(event.micros - start),
                event.text,
                event.origin
            );
        }
        (text, result)
    }
}

/// The values of `system/clocks.txt` (Linux or Windows).
#[must_use]
pub fn parse_clocks(text: &str) -> Clocks {
    let mut clocks = Clocks::default();
    let seconds = |value: &str| decimal_micros(value.trim_end_matches(" s").trim());
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else { continue };
        let value = value.trim();
        match key {
            "realtime seconds" => clocks.realtime = seconds(value),
            "realtime" if clocks.realtime.is_none() => clocks.realtime = parse_utc(value),
            "monotonic" => clocks.monotonic = seconds(value).and_then(|v| u64::try_from(v).ok()),
            "boottime" => clocks.boottime = seconds(value).and_then(|v| u64::try_from(v).ok()),
            "suspends this boot" => clocks.suspends = value.parse().ok(),
            "local offset" => clocks.offset = Some(value.to_owned()),
            _ => {}
        }
    }
    clocks
}

/// Seconds east of UTC of `+hh:mm` or `-hh:mm`.
fn offset_seconds(offset: &str) -> Option<i64> {
    let sign = match offset.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = offset[1..].split_once(':')?;
    Some(sign * (hours.parse::<i64>().ok()? * 3600 + minutes.parse::<i64>().ok()? * 60))
}

/// A `wevtutil` date: with a zone it is exact; without one it is local time, turned into UTC with
/// the local offset at collection.
fn wevtutil_date(value: &str, local_offset: Option<i64>) -> Option<i64> {
    parse_utc(value).or_else(|| Some(parse_utc(&format!("{value}Z"))? - local_offset? * MICROS))
}

/// The events of a `wevtutil qe /f:text` listing: blocks of `  Key: value` lines starting at
/// `Event[n]:`. Display event 4101 is a TDR; `Application Error` and `Windows Error Reporting`
/// events are crashes.
fn wevtutil_events(path: &str, text: &str, local_offset: Option<i64>) -> Vec<Event> {
    #[derive(Default)]
    struct Block {
        line: usize,
        date: Option<i64>,
        source: String,
        id: String,
        level: String,
        description: String,
        in_description: bool,
    }
    let finish = |block: Block, out: &mut Vec<Event>| {
        let Some(micros) = block.date else { return };
        let kind = match (block.source.as_str(), block.id.as_str()) {
            ("Application Error" | "Windows Error Reporting", _) => Kind::Crash,
            ("Display", "4101") | ("BugCheck" | "Microsoft-Windows-Kernel-LiveDump", _) => Kind::GpuError,
            _ if matches!(block.level.as_str(), "Error" | "Critical") => Kind::GpuError,
            _ => Kind::Milestone,
        };
        let text = format!("{} {} {}: {}", block.source, block.id, block.level, block.description);
        out.push(Event {
            micros,
            approx: false,
            kind,
            text: cut(&text),
            origin: format!("{path}:{}", block.line),
        });
    };
    let mut out = Vec::new();
    let mut block: Option<Block> = None;
    for (index, line) in text.lines().enumerate() {
        if line.starts_with("Event[") {
            if let Some(done) = block.take() {
                finish(done, &mut out);
            }
            block = Some(Block { line: index + 1, ..Block::default() });
            continue;
        }
        let Some(current) = block.as_mut() else { continue };
        // wevtutil ends some values with NUL characters (`Level: Information\0`).
        let blank = |c: char| c.is_whitespace() || c == '\0';
        let trimmed = line.trim_matches(blank);
        if current.in_description {
            if current.description.is_empty() && !trimmed.is_empty() {
                trimmed.clone_into(&mut current.description);
            }
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else { continue };
        let value = value.trim_matches(blank);
        match key {
            "Date" => current.date = wevtutil_date(value, local_offset),
            "Source" => value.clone_into(&mut current.source),
            "Event ID" => value.clone_into(&mut current.id),
            "Level" => value.clone_into(&mut current.level),
            "Description" => {
                current.in_description = true;
                value.clone_into(&mut current.description);
            }
            _ => {}
        }
    }
    if let Some(done) = block {
        finish(done, &mut out);
    }
    out
}

/// The events of a Windows entry: the System and Application `wevtutil` listings, the event
/// channel script lines (`<ISO time with offset> <id> <level> <provider>: <message>`) and the WER
/// kernel reports (`== <area>\<folder> (modified <UTC>) ==`). `local_offset` (seconds east) turns
/// local `wevtutil` dates into UTC.
#[must_use]
pub fn windows_events(path: &str, text: &str, local_offset: Option<i64>) -> Vec<Event> {
    let origin = |index: usize| format!("{path}:{}", index + 1);
    match path {
        "kernel/system-events.txt" | "kernel/application-events.txt" => {
            wevtutil_events(path, text, local_offset)
        }
        "kernel/graphics-channel-events.txt" => text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let (first, rest) = line.split_once(' ')?;
                let micros = parse_utc(first)?;
                let lower = rest.to_ascii_lowercase();
                let error = lower.contains(" error ") || lower.contains(" critical ");
                let kind = if error { Kind::GpuError } else { Kind::Milestone };
                Some(Event { micros, approx: false, kind, text: cut(rest), origin: origin(index) })
            })
            .collect(),
        "dumps/wer-kernel-reports.txt" => text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let (folder, when) = line.strip_prefix("== ")?.split_once(" (modified ")?;
                let micros = parse_utc(when.trim_end_matches(") =="))?;
                let text = cut(&format!("kernel report {folder}"));
                Some(Event { micros, approx: false, kind: Kind::GpuError, text, origin: origin(index) })
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "timeline_tests.rs"]
mod tests;
