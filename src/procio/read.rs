// SPDX-License-Identifier: MIT
//! The result types of the bounded file reads.

/// Which end of an over-long file to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Keep {
    /// The first `max_bytes`.
    #[default]
    Head,
    /// The last `max_bytes`.
    Tail,
}

/// How a file read ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadOutcome {
    /// `data` holds the contents (possibly truncated).
    Read,
    /// Permission denied (`EACCES`, `EPERM`, `ERROR_ACCESS_DENIED`).
    Denied,
    /// No such file.
    Missing,
    /// Any other error; `error` says which.
    #[default]
    Failed,
}

/// The result of a bounded file read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadResult {
    pub outcome: ReadOutcome,
    pub data: Vec<u8>,
    /// The file was larger than the cap.
    pub truncated: bool,
    /// OS error text when `outcome != Read`.
    pub error: String,
    /// The OS error number behind `error`, when there is one.
    pub os_error: Option<i32>,
}

impl ReadResult {
    /// Whether the read failed the way a device that stopped answering does: `EIO`, `ETIMEDOUT` or
    /// `ENXIO`, and `ENODEV` when `enodev` is set. Never on Windows, where the same numbers mean
    /// other things.
    #[must_use]
    pub fn is_device_io_error(&self, enodev: bool) -> bool {
        #[cfg(unix)]
        {
            use crate::sys::unix::{EIO, ENODEV, ENXIO, ETIMEDOUT};
            self.outcome == ReadOutcome::Failed
                && self
                    .os_error
                    .is_some_and(|code| matches!(code, EIO | ETIMEDOUT | ENXIO) || (enodev && code == ENODEV))
        }
        #[cfg(not(unix))]
        {
            let _ = enodev;
            false
        }
    }
}
