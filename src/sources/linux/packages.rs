// SPDX-License-Identifier: MIT
//! The package-manager sources.
//!
//! Only the package managers installed on the host get sources: a system has one, and the others
//! are not missing sources. A missing tool is "not installed", never "needs root".

use std::path::Path;

use crate::bundle::source::{Profile, Source};
use crate::sources::Tools;
use crate::units::Bytes;

use super::origin;
use super::usermode::repositories;

/// Substrings that keep a package line (case-insensitive): the GPU drivers and runtimes, and the
/// rest of the user-mode graphics stack, the kernel image and firmware packages and the display
/// servers and virtualisation packages that decide how the GPU is used. `libigc` rather than `igc`
/// so that `libsigc++` does not match.
pub const PKG_KEEP: &[&str] = &[
    "intel",
    "level-zero",
    "libze",
    "libigc",
    "igdgmm",
    "gmmlib",
    "igsc",
    "metee",
    "xpu",
    "opencl",
    "ocl-icd",
    "libva",
    "vpl",
    "mesa",
    "vulkan",
    "libdrm",
    "libgbm",
    "libegl",
    "libgl1",
    "libglx",
    "libglvnd",
    "libgles",
    "gallium",
    "linux-firmware",
    "linux-image",
    "linux-modules",
    "linux-headers",
    "kernel-core",
    "kernel-modules",
    "kernel-devel",
    "xserver-xorg-core",
    "xwayland",
    "mutter",
    "kwin",
    "gnome-shell",
    "wayland",
    "ffmpeg",
    "gstreamer1.0-vaapi",
    "qemu",
    "libvirt",
    "vfio",
];

/// Whether a package name is GPU-related by [`PKG_KEEP`] (case-insensitive).
#[must_use]
pub fn is_gpu_package(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    PKG_KEEP.iter().any(|needle| name.contains(needle))
}

/// Size cap of the GPU-related lines of `/var/log/dpkg.log`.
const DPKG_LOG_MAX: Bytes = Bytes::mib(1);
/// Size cap of `/var/log/apt/history.log`.
const APT_HISTORY_MAX: Bytes = Bytes::mib(1);
/// Size cap of the GPU-related lines of `/var/log/pacman.log`.
const PACMAN_LOG_MAX: Bytes = Bytes::mib(1);

/// The package sources for the package managers `tools` says are installed, in table order.
pub fn package_sources(tools: &Tools) -> Vec<Source> {
    let mut out = Vec::new();
    if tools.dpkg {
        out.push(
            Source::command(
                "packages/dpkg.txt",
                &["dpkg-query", "-W", "-f=${Package}\\t${Version}\\t${db:Status-Abbrev}\\n"],
                Profile::Minimal,
                "Installed GPU-related Debian packages.",
            )
            .keep_lines(PKG_KEEP),
        );
    }
    if tools.rpm {
        out.push(
            Source::command(
                "packages/rpm.txt",
                &["rpm", "-qa", "--qf", "%{NAME}\\t%{VERSION}-%{RELEASE}\\t%{ARCH}\\t%{VENDOR}\\n"],
                Profile::Minimal,
                "Installed GPU-related RPM packages.",
            )
            .keep_lines(PKG_KEEP),
        );
    }
    if tools.pacman {
        out.push(
            Source::command(
                "packages/pacman.txt",
                &["pacman", "-Q"],
                Profile::Minimal,
                "Installed GPU-related Arch Linux packages.",
            )
            .keep_lines(PKG_KEEP),
        );
    }
    out.push(Source::builtin(
        "packages/repositories.txt",
        Box::new(|reader| repositories(reader, Path::new("/"), "packages/repositories.txt")),
        Profile::Default,
        "Package repositories the driver and libraries were installed from.",
    ));
    if tools.dpkg && tools.apt_cache {
        out.push(
            Source::builtin(
                "packages/apt-origin.txt",
                Box::new(|_| origin::apt_origin("packages/apt-origin.txt")),
                Profile::Default,
                "The repository each installed GPU-related Debian package came from.",
            )
            .timeout(origin::SOURCE_TIMEOUT),
        );
    }
    if tools.dnf {
        // `-C`: the local cache only, never a metadata download.
        out.push(
            Source::command(
                "packages/dnf-origin.txt",
                &["dnf", "-C", "-q", "list", "--installed"],
                Profile::Default,
                "The repository each installed GPU-related RPM package came from.",
            )
            .keep_lines(PKG_KEEP)
            .timeout(origin::SOURCE_TIMEOUT),
        );
    }
    if tools.pacman {
        out.push(
            Source::builtin(
                "packages/pacman-origin.txt",
                Box::new(|_| origin::pacman_origin("packages/pacman-origin.txt")),
                Profile::Default,
                "The repository each installed GPU-related Arch package came from, and the AUR ones.",
            )
            .timeout(origin::SOURCE_TIMEOUT),
        );
    }
    out.push(
        Source::file(
            "packages/dpkg-log.txt",
            "/var/log/dpkg.log",
            Profile::Default,
            "Recent Debian package installs and upgrades.",
        )
        .keep_lines(PKG_KEEP)
        .tail()
        .cap(DPKG_LOG_MAX),
    );
    out.push(
        Source::file(
            "packages/apt-history.log",
            "/var/log/apt/history.log",
            Profile::Default,
            "Recent apt transactions.",
        )
        .tail()
        .cap(APT_HISTORY_MAX),
    );
    if tools.rpm {
        out.push(
            Source::command(
                "packages/rpm-last.txt",
                &["rpm", "-qa", "--last"],
                Profile::Default,
                "RPM packages by install time.",
            )
            .keep_lines(PKG_KEEP),
        );
    }
    // The log is filtered before the cap, so the tail holds the last GPU-related transactions
    // however busy the rest of the log is.
    if tools.pacman {
        out.push(
            Source::file(
                "packages/pacman-log.txt",
                "/var/log/pacman.log",
                Profile::Default,
                "Recent pacman installs and upgrades of GPU-related packages.",
            )
            .keep_lines(PKG_KEEP)
            .tail()
            .cap(PACMAN_LOG_MAX),
        );
    }
    out
}

#[cfg(test)]
#[path = "packages_tests.rs"]
mod tests;
