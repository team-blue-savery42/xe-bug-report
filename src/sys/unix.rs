// SPDX-License-Identifier: MIT
//! Safe wrappers over the few `libc` calls xe-bug-report needs. Every `unsafe` block carries a
//! `// SAFETY:` comment.
#![allow(unsafe_code)]

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// `O_NOCTTY`: opening a terminal device must not make it the controlling terminal.
pub const O_NOCTTY: i32 = libc::O_NOCTTY;

/// `O_NONBLOCK`: reads of pipes, FIFOs and record devices such as `/dev/kmsg` fail with
/// `WouldBlock` instead of waiting for more data.
pub const O_NONBLOCK: i32 = libc::O_NONBLOCK;

/// `EPERM` (1): operation not permitted.
pub const EPERM: i32 = libc::EPERM;
/// `EACCES` (13): permission denied.
pub const EACCES: i32 = libc::EACCES;
/// `ENOENT` (2): no such file, or no such generic netlink family.
pub const ENOENT: i32 = libc::ENOENT;
/// `EIO` (5): input/output error.
pub const EIO: i32 = libc::EIO;
/// `EPROTONOSUPPORT`: the kernel has no netlink protocol.
pub const EPROTONOSUPPORT: i32 = libc::EPROTONOSUPPORT;
/// `EAFNOSUPPORT`: the kernel has no netlink address family.
pub const EAFNOSUPPORT: i32 = libc::EAFNOSUPPORT;
/// `ENODEV`: a driver file that does not apply to this device (an eDP PSR status without eDP).
pub const ENODEV: i32 = libc::ENODEV;
/// `ETIMEDOUT`: the device did not answer a request in time.
pub const ETIMEDOUT: i32 = libc::ETIMEDOUT;
/// `ENXIO`: no such device or address.
pub const ENXIO: i32 = libc::ENXIO;

/// The signal [`on_interrupt`] caught while an [`InterruptGuard`] is installed; 0 for none.
static INTERRUPTED: AtomicI32 = AtomicI32::new(0);

/// The signal handler of [`InterruptGuard`]; storing an atomic is async-signal-safe.
extern "C" fn on_interrupt(signal: libc::c_int) {
    INTERRUPTED.store(signal, Ordering::SeqCst);
}

/// While alive, SIGINT and SIGTERM no longer end the process.
///
/// [`InterruptGuard::seen`] says whether one arrived. For a step that must not be cut off
/// half-way, such as a kernel trace that would keep recording after the process ended.
#[derive(Debug)]
pub struct InterruptGuard {
    /// The signals whose handler was replaced, with the action to put back.
    previous: Vec<(libc::c_int, libc::sigaction)>,
}

impl InterruptGuard {
    /// Installs the handler for SIGINT and SIGTERM.
    #[must_use]
    pub fn install() -> Self {
        INTERRUPTED.store(0, Ordering::SeqCst);
        let mut previous = Vec::new();
        for signal in [libc::SIGINT, libc::SIGTERM] {
            // SAFETY: an all-zero `sigaction` is a valid value of the plain C struct.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = on_interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: `sa_mask` is a valid `sigset_t` inside `action`.
            unsafe { libc::sigemptyset(&raw mut action.sa_mask) };
            // SAFETY: as above.
            let mut old: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: both pointers are to live `sigaction` values; the handler only stores an
            // atomic, which is async-signal-safe.
            if unsafe { libc::sigaction(signal, &raw const action, &raw mut old) } == 0 {
                previous.push((signal, old));
            }
        }
        Self { previous }
    }

    /// Whether SIGINT or SIGTERM arrived since [`install`](Self::install).
    #[must_use]
    pub fn seen(&self) -> bool {
        INTERRUPTED.load(Ordering::SeqCst) != 0
    }

    /// The signal that arrived, as the person who sent it knows it: `Ctrl+C` for SIGINT.
    #[must_use]
    pub fn signal_name(&self) -> Option<&'static str> {
        match INTERRUPTED.load(Ordering::SeqCst) {
            0 => None,
            libc::SIGINT => Some("Ctrl+C"),
            libc::SIGTERM => Some("SIGTERM"),
            _ => Some("a signal"),
        }
    }
}

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        for (signal, old) in &self.previous {
            // SAFETY: `old` is the action `sigaction` returned for this signal in `install`.
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

/// The effective user id.
pub fn euid() -> u32 {
    // SAFETY: geteuid takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

/// Whether the effective user may read and write `path`, by the kernel's own permission check
/// (`faccessat(AT_FDCWD, path, R_OK | W_OK, AT_EACCESS)`: mode bits, ACLs and capabilities, without
/// opening the node, so a device driver is never entered). False for a path with a NUL byte.
pub fn can_read_write(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;

    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call; faccessat reads it
    // and touches no other memory.
    let rc = unsafe {
        libc::faccessat(libc::AT_FDCWD, c_path.as_ptr(), libc::R_OK | libc::W_OK, libc::AT_EACCESS)
    };
    rc == 0
}

/// Sends SIGKILL to the process group `pgid` (`kill(-pgid, SIGKILL)`); errors are ignored.
///
/// A `pgid` of 0 or one that does not fit a positive `pid_t` is refused: `kill(-0, ..)` would
/// signal the caller's own group.
pub fn kill_process_group(pgid: u32) {
    let Ok(pgid) = libc::pid_t::try_from(pgid) else {
        return;
    };
    if pgid <= 0 {
        return;
    }
    // SAFETY: kill takes two integers and touches no memory; `-pgid` is negative and non-zero, so it
    // names exactly one process group and never the caller's own group or "all processes".
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

/// Prepares the child of `cmd` before exec: SIGCHLD back to its default disposition, so a parent
/// that ignores it does not leak that into tools that wait for their own children, and core dumps
/// off (`RLIMIT_CORE` 0), so a crashing tool does not leave a `core` file in the user's directory.
pub fn prepare_child(cmd: &mut Command) {
    set_sigchld_in_child(cmd, libc::SIG_DFL);
    disable_core_dumps_in_child(cmd);
}

fn disable_core_dumps_in_child(cmd: &mut Command) {
    // SAFETY: the closure runs between fork and exec, so it may only call async-signal-safe
    // functions; `setrlimit` is one (a single system call), it takes a pointer to a stack-local
    // struct, allocates nothing and takes no locks. A failure is ignored: the limit is a courtesy.
    unsafe {
        cmd.pre_exec(|| {
            let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            libc::setrlimit(libc::RLIMIT_CORE, &none);
            Ok(())
        });
    }
}

/// Makes `cmd` ignore SIGCHLD in the child (the disposition survives exec). Test support: it lets a
/// test run a copy of the test binary as a process whose SIGCHLD is ignored, without changing the
/// disposition of the multi-threaded test process itself.
#[cfg(test)]
pub(crate) fn ignore_sigchld_in_child(cmd: &mut Command) {
    set_sigchld_in_child(cmd, libc::SIG_IGN);
}

fn set_sigchld_in_child(cmd: &mut Command, handler: libc::sighandler_t) {
    // SAFETY: the closure runs between fork and exec, so it may only call async-signal-safe
    // functions; it calls `libc::signal`, which is one, allocates nothing and takes no locks.
    unsafe {
        cmd.pre_exec(move || {
            libc::signal(libc::SIGCHLD, handler);
            Ok(())
        });
    }
}

/// `CLOCK_MONOTONIC` now. `/dev/kmsg` stamps use the printk clock, which starts at the same point
/// but can drift from it by seconds over days.
pub fn monotonic_now() -> Duration {
    clock_now(libc::CLOCK_MONOTONIC)
}

/// The value of `clock` now; zero when it cannot be read.
fn clock_now(clock: libc::clockid_t) -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid, writable timespec for the duration of the call.
    let rc = unsafe { libc::clock_gettime(clock, &raw mut ts) };
    if rc != 0 {
        return Duration::ZERO;
    }
    let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nanos = u32::try_from(ts.tv_nsec).unwrap_or(0);
    Duration::new(secs, nanos)
}

/// The system clocks read one after the other.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Clocks {
    /// `CLOCK_REALTIME`: time since the Unix epoch.
    pub realtime: Duration,
    /// `CLOCK_MONOTONIC`: time since boot, without the time suspended.
    pub monotonic: Duration,
    /// `CLOCK_BOOTTIME`: time since boot, with the time suspended (the monotonic clock elsewhere).
    pub boottime: Duration,
    /// The local time zone's offset from UTC now, in seconds east.
    pub utc_offset_secs: i64,
}

/// The clocks now.
#[must_use]
pub fn clocks_now() -> Clocks {
    #[cfg(target_os = "linux")]
    let boottime_clock = libc::CLOCK_BOOTTIME;
    #[cfg(not(target_os = "linux"))]
    let boottime_clock = libc::CLOCK_MONOTONIC;
    let realtime = clock_now(libc::CLOCK_REALTIME);
    let monotonic = clock_now(libc::CLOCK_MONOTONIC);
    let boottime = clock_now(boottime_clock);
    Clocks { realtime, monotonic, boottime, utc_offset_secs: utc_offset_secs(realtime) }
}

/// The local UTC offset at `realtime` (since the epoch), from `localtime_r`; 0 when unknown.
fn utc_offset_secs(realtime: Duration) -> i64 {
    let Ok(secs) = libc::time_t::try_from(realtime.as_secs()) else { return 0 };
    // SAFETY: a zeroed `tm` is a valid value (all integers and a null zone pointer).
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call; `localtime_r` is thread-safe.
    let result = unsafe { libc::localtime_r(&raw const secs, &raw mut tm) };
    // `c_long` is 32 bits wide on 32-bit targets.
    #[allow(clippy::useless_conversion)]
    let offset = i64::from(tm.tm_gmtoff);
    if result.is_null() { 0 } else { offset }
}

/// A generic netlink socket (`AF_NETLINK`, `SOCK_RAW | SOCK_CLOEXEC`, `NETLINK_GENERIC`), closed on drop.
#[derive(Debug)]
pub struct NetlinkSocket {
    fd: std::os::fd::OwnedFd,
}

#[cfg(target_os = "linux")]
impl NetlinkSocket {
    /// Opens the socket with `SO_RCVTIMEO` = `recv_timeout` (at least one millisecond: a zero
    /// timeout would mean "block forever").
    pub fn open_generic(recv_timeout: Duration) -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        // SAFETY: socket takes three integers and returns a new descriptor or -1.
        let raw = unsafe {
            libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_GENERIC)
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a freshly created descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };

        // SAFETY: sockaddr_nl is plain data for which all-zero bytes is a valid value.
        let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        addr.nl_pid = 0; // let the kernel choose the port id
        addr.nl_groups = 0;
        // SAFETY: `addr` is a valid sockaddr_nl and the length passed is its size.
        let rc = unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&raw const addr).cast::<libc::sockaddr>(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        let timeout = recv_timeout.max(Duration::from_millis(1));
        let tv = libc::timeval {
            tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
            tv_usec: timeout.subsec_micros() as libc::suseconds_t, // below 1_000_000: fits
        };
        // SAFETY: `tv` is a valid timeval and the length passed is its size.
        let rc = unsafe {
            libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&raw const tv).cast::<libc::c_void>(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd })
    }

    /// Sends one message to the kernel (port 0).
    pub fn send(&self, msg: &[u8]) -> io::Result<()> {
        use std::os::fd::AsRawFd;

        // SAFETY: sockaddr_nl is plain data for which all-zero bytes is a valid value.
        let mut dest: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        dest.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        dest.nl_pid = 0; // the kernel
        dest.nl_groups = 0;
        loop {
            // SAFETY: `msg` is valid for `msg.len()` bytes, `dest` is a valid sockaddr_nl and the
            // length passed is its size; the descriptor is owned by `self` and open.
            let sent = unsafe {
                libc::sendto(
                    self.fd.as_raw_fd(),
                    msg.as_ptr().cast::<libc::c_void>(),
                    msg.len(),
                    0,
                    (&raw const dest).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
                )
            };
            if sent < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if sent as usize != msg.len() {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "short netlink send"));
            }
            return Ok(());
        }
    }

    /// Receives one datagram into `buf`; `WouldBlock`/`TimedOut` when `SO_RCVTIMEO` expires.
    ///
    /// A datagram longer than `buf` is an `InvalidData` error instead of a silently cut message
    /// (`MSG_TRUNC`). Netlink dumps can fill 16 KiB or more per datagram: pass a buffer of at
    /// least 32 KiB.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;

        loop {
            // SAFETY: `buf` is valid for writes of `buf.len()` bytes; the descriptor is owned by
            // `self` and open. With MSG_TRUNC the kernel copies at most `buf.len()` bytes but
            // returns the real datagram length.
            let got = unsafe {
                libc::recv(
                    self.fd.as_raw_fd(),
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len(),
                    libc::MSG_TRUNC,
                )
            };
            if got < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            let got = got as usize;
            if got > buf.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "netlink datagram larger than the receive buffer",
                ));
            }
            return Ok(got);
        }
    }
}

#[cfg(not(target_os = "linux"))]
impl NetlinkSocket {
    /// Netlink exists on Linux only; always `Unsupported` here.
    pub fn open_generic(recv_timeout: Duration) -> io::Result<Self> {
        let _ = recv_timeout;
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// Netlink exists on Linux only; always `Unsupported` here.
    pub fn send(&self, msg: &[u8]) -> io::Result<()> {
        let _ = (&self.fd, msg);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    /// Netlink exists on Linux only; always `Unsupported` here.
    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let _ = (&self.fd, buf);
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

/// Flushes nothing and runs no exit handlers: `_exit(code)`. For the Level Zero probe child, whose
/// loaded driver may hang in its own exit handlers on a wedged GPU after the result is written.
pub fn exit_immediately(code: i32) -> ! {
    // SAFETY: `_exit` takes an integer, never returns and touches no memory of this process.
    unsafe { libc::_exit(code) }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "unix_tests.rs"]
mod tests;
