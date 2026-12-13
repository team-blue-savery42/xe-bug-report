// SPDX-License-Identifier: MIT
// The kernel the compile checks build; see src/sources/probe_kernel.rs.
kernel void xe_bug_report_probe(global uint *out, uint seed) {
    size_t i = get_global_id(0);
    out[i] = (uint)i * 2654435761u ^ seed;
}
