// SPDX-License-Identifier: MIT
//! The health of each GPU, derived from the kernel log.
//!
//! On a GPU whose GT no longer answers, an xe read that takes forcewake raises a kernel `WARN` (a panic
//! with `panic_on_warn=1`) and an uncorrectable `PCIe` error; on a card whose firmware is not up, a `PMT`
//! read gets no completion and can take the card off the bus. [`replay`] follows the driver's own
//! messages to tell those GPUs apart, and [`verdict`] says whether a source may touch them.
//!
//! Pure logic: nothing here reads a file.

use std::collections::BTreeMap;
use std::fmt;

use crate::bundle::source::Touch;
use crate::kernel_log::shorten;
use crate::pci::PciAddress;

/// Evidence entries kept per GPU.
const MAX_EVIDENCE: usize = 5;
/// The kernel drivers of Intel GPUs. A GPU bound to anything else is not ours to judge.
const GPU_DRIVERS: [&str; 2] = ["xe", "i915"];

/// What the xe driver says when a GT stops answering register reads.
const GT_FAILURES: [&str; 2] = ["MMIO unreliable", "failed to acknowledge awake request"];

/// How far a GPU can be trusted.
///
/// The derived order is only the declaration order. How the states rank when several causes apply
/// is decided where `DeviceState` derives it: `OtherDriver`, then `Failed`, `NoDriver`,
/// `Wedged`, `Ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GpuState {
    Ok,
    /// The driver gave up on the GPU and blocks work (xe wedged, survivability mode).
    Wedged,
    /// The `GT` or the `PCIe` link does not answer.
    Failed,
    /// The driver's probe failed.
    NoDriver,
    /// Bound to a driver other than xe and i915 (for example `vfio-pci`).
    OtherDriver,
}

impl GpuState {
    /// The state as it reads in a reason: "GPU 0000:03:00.0 is failed".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Wedged => "wedged",
            Self::Failed => "failed",
            Self::NoDriver => "without driver",
            Self::OtherDriver => "bound to another driver",
        }
    }
}

impl fmt::Display for GpuState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.label())
    }
}

/// Whether [`replay_with`] honours the lines that end a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resets {
    /// Driver re-initialisation, PCI error resume, AER recovery and GT reset clear what they end.
    Apply,
    /// Only failures count: during a run a GPU can get worse but not better.
    Ignore,
}

/// A cause of unhealth with the log line that set it; the number orders causes by age.
type Cause = Option<(u64, String)>;

/// Why a GPU is not `Ok`, one entry per independent cause.
///
/// Keeping the causes apart is what lets a GT reset or a successful PCI error recovery clear only
/// its own failure, and leaves a wedged device wedged after its recovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Causes {
    wedged: Cause,
    no_driver: Cause,
    /// PCI error recovery began and has not been reported finished, or the AER recovery failed.
    recovery: Cause,
    /// Failures nothing but a driver re-initialisation ends: permanent PCI failure, PCODE
    /// timeout, a failed check.
    fatal: Cause,
    /// The failed GTs by number.
    gts: BTreeMap<u8, (u64, String)>,
    /// The age of the newest cause.
    clock: u64,
}

/// One cause to set or clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Wedged,
    NoDriver,
    Recovery,
    Fatal,
    Gt(u8),
}

/// What a log line does to the causes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// The driver initialised the GPU anew.
    Reset,
    Set(Kind),
    Clear(Kind),
}

/// What is known of one GPU.
///
/// `state` and `evidence` are kept in sync with the private causes by [`replay`] and
/// [`DeviceState::mark_failed`]; callers read them and must not set them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceState {
    pub bdf: PciAddress,
    /// Bound driver name, if any.
    pub driver: Option<String>,
    pub state: GpuState,
    /// Why: at most 5 kernel lines or check results that set a cause, newest last. Lines that end
    /// a failure are not kept.
    pub evidence: Vec<String>,
    causes: Causes,
}

impl DeviceState {
    /// A GPU with nothing known against it.
    #[must_use]
    pub fn new(bdf: PciAddress, driver: Option<String>) -> Self {
        let mut state =
            Self { bdf, driver, state: GpuState::Ok, evidence: Vec::new(), causes: Causes::default() };
        state.refresh();
        state
    }

    /// Records a failed check (for example [`config_space_dead`]); only a driver
    /// re-initialisation seen in the log ends it.
    pub fn mark_failed(&mut self, evidence: &str) {
        self.set(Kind::Fatal, evidence);
    }

    /// The line that decides `state`: for `Failed` the newest of the failing causes, so a later
    /// line about another cause never replaces it. None when the state is `Ok` or `OtherDriver`.
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        let causes = &self.causes;
        let cause = match self.state {
            GpuState::Failed => causes
                .recovery
                .iter()
                .chain(&causes.fatal)
                .chain(causes.gts.values())
                .max_by_key(|(age, _)| *age),
            GpuState::NoDriver => causes.no_driver.as_ref(),
            GpuState::Wedged => causes.wedged.as_ref(),
            GpuState::Ok | GpuState::OtherDriver => None,
        };
        cause.map(|(_, line)| line.as_str())
    }

    /// Whether the kernel's xe or i915 driver is bound.
    #[must_use]
    pub fn is_gpu_driver(&self) -> bool {
        self.driver.as_deref().is_some_and(|name| GPU_DRIVERS.contains(&name))
    }

    /// Derives `state` from the causes. The ranking, worst first: bound to another driver (not
    /// ours to judge), failed (a GT, PCI recovery or PCODE failure), failed probe, wedged, ok.
    fn refresh(&mut self) {
        let causes = &self.causes;
        self.state = if self.driver.is_some() && !self.is_gpu_driver() {
            GpuState::OtherDriver
        } else if causes.recovery.is_some() || causes.fatal.is_some() || !causes.gts.is_empty() {
            GpuState::Failed
        } else if causes.no_driver.is_some() {
            GpuState::NoDriver
        } else if causes.wedged.is_some() {
            GpuState::Wedged
        } else {
            GpuState::Ok
        };
    }

    /// Records `line` as the cause of `kind` and as evidence.
    fn set(&mut self, kind: Kind, line: &str) {
        let line = shorten(line.trim());
        self.causes.clock += 1;
        let cause = (self.causes.clock, line.clone());
        match kind {
            Kind::Wedged => self.causes.wedged = Some(cause),
            Kind::NoDriver => self.causes.no_driver = Some(cause),
            Kind::Recovery => self.causes.recovery = Some(cause),
            Kind::Fatal => self.causes.fatal = Some(cause),
            Kind::Gt(gt) => {
                self.causes.gts.insert(gt, cause);
            }
        }
        if self.evidence.last() != Some(&line) {
            if self.evidence.len() == MAX_EVIDENCE {
                self.evidence.remove(0);
            }
            self.evidence.push(line);
        }
        self.refresh();
    }

    /// Ends the cause of `kind`; the evidence goes when nothing is wrong any more.
    fn clear(&mut self, kind: Kind) {
        match kind {
            Kind::Wedged => self.causes.wedged = None,
            Kind::NoDriver => self.causes.no_driver = None,
            Kind::Recovery => self.causes.recovery = None,
            Kind::Fatal => self.causes.fatal = None,
            Kind::Gt(gt) => {
                self.causes.gts.remove(&gt);
            }
        }
        self.refresh();
        if self.state == GpuState::Ok {
            self.evidence.clear();
        }
    }

    fn change(&mut self, change: Change, line: &str) {
        match change {
            Change::Reset => {
                self.causes = Causes::default();
                self.evidence.clear();
                self.refresh();
            }
            Change::Set(kind) => self.set(kind, line),
            Change::Clear(kind) => self.clear(kind),
        }
    }
}

/// The text that marks a line as about this GPU or one of its bridges, built once per replay.
struct Tags {
    gpu: String,
    reinit: String,
    bridges: Vec<String>,
}

/// Whether `tag` occurs in `line` as a whole address, not as the tail of a wider domain.
fn tagged(line: &str, tag: &str) -> bool {
    line.match_indices(tag).any(|(at, _)| !line[..at].ends_with(|c: char| c.is_ascii_hexdigit()))
}

/// The number of the first `GT<n>:` of `line`.
fn gt_of(line: &str) -> Option<u8> {
    line.match_indices("GT").find_map(|(at, _)| {
        if line[..at].ends_with(|c: char| c.is_ascii_alphanumeric()) {
            return None;
        }
        let digits = line[at + 2..].split_once(':')?.0;
        digits.parse::<u8>().ok()
    })
}

/// Whether the PCI error line reports the permanent failure channel state (3).
fn permanent_failure(line: &str) -> bool {
    line.split_once("PCI error: detected state = ")
        .is_some_and(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next() == Some("3"))
}

/// Applies kernel log `lines` (oldest first) to `state`. `bridges` are the ports above the
/// GPU (`upstream_bridges`); their AER recovery lines count for it.
pub fn replay(state: &mut DeviceState, bridges: &[PciAddress], lines: &str) {
    replay_with(state, bridges, lines, Resets::Apply);
}

/// [`replay`], optionally ignoring the lines that end a failure.
pub fn replay_with(state: &mut DeviceState, bridges: &[PciAddress], lines: &str, resets: Resets) {
    let gpu = state.bdf.to_string();
    let tags = Tags {
        reinit: format!("for {gpu} "),
        gpu: format!("{gpu}:"),
        bridges: bridges.iter().map(|bridge| format!("{bridge}:")).collect(),
    };
    for line in lines.lines() {
        let change = if line.contains(&tags.reinit)
            && (line.contains("Initialized xe ") || line.contains("Initialized i915 "))
        {
            (resets == Resets::Apply).then_some(Change::Reset)
        } else if tagged(line, &tags.gpu) {
            gpu_change(line, resets)
        } else if tags.bridges.iter().any(|tag| tagged(line, tag)) {
            bridge_change(line, resets)
        } else {
            None
        };
        if let Some(change) = change {
            state.change(change, line);
        }
    }
}

/// What a line of the GPU's own driver or the driver core does.
fn gpu_change(line: &str, resets: Resets) -> Option<Change> {
    let apply = resets == Resets::Apply;
    let gt = gt_of(line);
    let has = |texts: &[&str]| texts.iter().any(|text| line.contains(text));
    Some(if line.contains("PCI error: resume") {
        return apply.then_some(Change::Clear(Kind::Recovery));
    } else if permanent_failure(line) || line.contains("PCODE: initialization timedout") {
        Change::Set(Kind::Fatal)
    } else if has(&["PCI error: detected state", "PCI error: MMIO enabled", "PCI error: slot reset"]) {
        Change::Set(Kind::Recovery)
    } else if let Some(gt) = gt.filter(|_| has(&GT_FAILURES)) {
        Change::Set(Kind::Gt(gt))
    } else if let Some(gt) = gt.filter(|_| line.contains("reset done")) {
        return apply.then_some(Change::Clear(Kind::Gt(gt)));
    } else if has(&["probe with driver xe failed", "probe with driver i915 failed"]) {
        // Only an `Initialized` line ends it: a later bind without a DRM card (boot survivability
        // mode, for example) stays as logged.
        Change::Set(Kind::NoDriver)
    } else if has(&[
        "declared wedged",
        "declaring it wedged",
        "device wedged, ",
        "SURVIVABILITY: Boot Mode enabled!",
        "SURVIVABILITY: Runtime Mode enabled!",
    ]) {
        Change::Set(Kind::Wedged)
    } else {
        return None;
    })
}

/// What a line of a bridge above the GPU does.
fn bridge_change(line: &str, resets: Resets) -> Option<Change> {
    if line.contains("AER: device recovery failed") {
        Some(Change::Set(Kind::Recovery))
    } else if line.contains("AER: device recovery successful") && resets == Resets::Apply {
        Some(Change::Clear(Kind::Recovery))
    } else {
        None
    }
}

/// `Some(evidence)` when the first 4 bytes of PCI config space read all-ones.
#[must_use]
pub fn config_space_dead(config_head: &[u8]) -> Option<String> {
    (config_head.first_chunk::<4>()? == &[0xff; 4])
        .then(|| "PCI config space reads all ones (the device does not answer)".to_owned())
}

/// The verdict of `DeviceGate::verdict` for these states: `Some(reason)` when a source with this
/// `touch` must not run.
#[must_use]
pub fn verdict(states: &[DeviceState], panic_on_warn: bool, touch: Touch) -> Option<String> {
    // A WARN in the driver only kills the host when panic_on_warn is set.
    let unusable = |state: &DeviceState| match state.state {
        GpuState::Failed => true,
        GpuState::Wedged => panic_on_warn,
        _ => false,
    };
    let evidence = |state: &DeviceState| {
        state.reason().filter(|line| !line.is_empty()).map_or_else(String::new, |line| format!(" ({line})"))
    };
    match touch {
        Touch::None => None,
        Touch::Driver(bdf) => {
            let state = states.iter().find(|state| state.bdf == bdf)?;
            (unusable(state) || state.state == GpuState::NoDriver).then(|| {
                format!(
                    "not read: GPU {bdf} is {}{}; reading it through the driver can hang or crash the host \
                     (--ignore-gpu-state reads it anyway)",
                    state.state,
                    evidence(state)
                )
            })
        }
        Touch::AllGpus => {
            let state = states.iter().find(|state| state.is_gpu_driver() && unusable(state))?;
            Some(format!(
                "not run: it opens every GPU, and GPU {} is {}{}; this can hang or crash the host \
                 (--ignore-gpu-state runs it anyway)",
                state.bdf,
                state.state,
                evidence(state)
            ))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "gpu_state_tests.rs"]
mod tests;
