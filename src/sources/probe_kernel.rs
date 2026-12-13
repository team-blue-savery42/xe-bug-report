// SPDX-License-Identifier: MIT
//! The kernel the compile checks build: OpenCL C for the OpenCL check, and the same kernel as
//! SPIR-V for the Level Zero check. It writes a hash of each work item's id; it is built, never
//! run.
//!
//! `probe_kernel.spv` is generated from `probe_kernel.cl` with
//! `clang -cl-std=CL1.2 -target spir64-unknown-unknown -O2 -emit-llvm -c probe_kernel.cl -o probe.bc`
//! and `llvm-spirv probe.bc -o probe_kernel.spv`, and checked with `spirv-val`.

/// The kernel's name.
pub const NAME: &std::ffi::CStr = c"xe_bug_report_probe";
/// The OpenCL C source.
pub const SOURCE: &str = include_str!("probe_kernel.cl");
/// The SPIR-V module.
pub const SPIRV: &[u8] = include_bytes!("probe_kernel.spv");

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_spirv_module_holds_the_named_kernel() {
        assert_eq!(SPIRV[..4], 0x0723_0203u32.to_le_bytes(), "the SPIR-V magic number, little-endian");
        assert_eq!(SPIRV.len() % 4, 0);
        let name = NAME.to_bytes();
        assert!(SPIRV.windows(name.len()).any(|w| w == name), "the entry point name");
        assert!(SOURCE.contains(&format!("kernel void {}(", NAME.to_str().unwrap())));
    }
}
