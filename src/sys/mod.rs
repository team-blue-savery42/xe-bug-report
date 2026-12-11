// SPDX-License-Identifier: MIT
//! The only `unsafe` code: thin, documented wrappers over `libc` and `windows-sys`.

#[cfg(any(target_os = "linux", windows))]
pub mod dynlib;
#[cfg(any(target_os = "linux", windows))]
pub mod level_zero;
#[cfg(any(target_os = "linux", windows))]
pub mod opencl;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;
