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

/// `CLOCK_MONOTONIC` now, the clock `/dev/kmsg` timestamps use.
pub fn monotonic_now() -> Duration {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` is a valid, writable timespec for the duration of the call.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return Duration::ZERO;
    }
    let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nanos = u32::try_from(ts.tv_nsec).unwrap_or(0);
    Duration::new(secs, nanos)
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

/// A minimal, safe binding of the Level Zero loader (`libze_loader.so.1`), loaded at run time with
/// `dlopen`, for the liveness probe and the read-only enumeration. Struct layouts, `stype` values
/// and signatures follow `level_zero/ze_api.h` and `level_zero/zes_api.h` (Level Zero 1.x); every
/// descriptor is passed with `pNext = NULL`, except the IP version extension chained to the device
/// properties.
///
/// Handles are created only by this module, from successful calls. The context, the device memory
/// and the command list free themselves on drop, in the order their borrows force (memory and list
/// before their context). A caller that must not wait for a stuck GPU can `std::mem::forget`
/// them instead; the process then exits without freeing them.
#[cfg(target_os = "linux")]
pub mod level_zero {
    use std::ffi::{CStr, c_char, c_void};

    pub mod metrics;

    /// `ze_result_t`.
    pub type ZeResult = u32;
    /// `ZE_RESULT_SUCCESS`.
    pub const ZE_RESULT_SUCCESS: ZeResult = 0;
    /// `ZE_RESULT_NOT_READY`: the wait timed out.
    pub const ZE_RESULT_NOT_READY: ZeResult = 1;
    /// `ZE_INIT_FLAG_GPU_ONLY`.
    pub const ZE_INIT_FLAG_GPU_ONLY: u32 = 1;

    /// The loader's file name.
    pub const LOADER: &str = "libze_loader.so.1";
    /// The byte the probe fills device memory with.
    pub static FILL_PATTERN: u8 = 0xa5;

    const ZE_STRUCTURE_TYPE_DEVICE_PROPERTIES: u32 = 0x3;
    const ZE_STRUCTURE_TYPE_CONTEXT_DESC: u32 = 0xd;
    const ZE_STRUCTURE_TYPE_COMMAND_QUEUE_DESC: u32 = 0xe;
    const ZE_STRUCTURE_TYPE_DEVICE_MEM_ALLOC_DESC: u32 = 0x15;
    /// `ZE_COMMAND_QUEUE_MODE_ASYNCHRONOUS`: appends return at once and the host waits explicitly,
    /// so a fill that never completes cannot block the append itself.
    const ZE_COMMAND_QUEUE_MODE_ASYNCHRONOUS: u32 = 2;
    const ZE_COMMAND_QUEUE_PRIORITY_NORMAL: u32 = 0;
    const ZE_MAX_DEVICE_NAME: usize = 256;
    const ZE_MAX_DEVICE_UUID_SIZE: usize = 16;

    type Handle = *mut c_void;

    /// `ze_device_properties_t`.
    #[repr(C)]
    struct ZeDeviceProperties {
        stype: u32,
        p_next: *mut c_void,
        device_type: u32,
        vendor_id: u32,
        device_id: u32,
        flags: u32,
        subdevice_id: u32,
        core_clock_rate: u32,
        max_mem_alloc_size: u64,
        max_hardware_contexts: u32,
        max_command_queue_priority: u32,
        num_threads_per_eu: u32,
        physical_eu_simd_width: u32,
        num_eus_per_subslice: u32,
        num_subslices_per_slice: u32,
        num_slices: u32,
        timer_resolution: u64,
        timestamp_valid_bits: u32,
        kernel_timestamp_valid_bits: u32,
        uuid: [u8; ZE_MAX_DEVICE_UUID_SIZE],
        name: [c_char; ZE_MAX_DEVICE_NAME],
    }

    /// `ze_context_desc_t`.
    #[repr(C)]
    struct ZeContextDesc {
        stype: u32,
        p_next: *const c_void,
        flags: u32,
    }

    /// `ze_device_mem_alloc_desc_t`.
    #[repr(C)]
    struct ZeDeviceMemAllocDesc {
        stype: u32,
        p_next: *const c_void,
        flags: u32,
        ordinal: u32,
    }

    /// `ze_command_queue_desc_t`.
    #[repr(C)]
    struct ZeCommandQueueDesc {
        stype: u32,
        p_next: *const c_void,
        ordinal: u32,
        index: u32,
        flags: u32,
        mode: u32,
        priority: u32,
    }

    // The x86-64 and AArch64 layouts of the header, checked at compile time.
    const _: () = assert!(std::mem::size_of::<ZeDeviceProperties>() == 368);
    const _: () = assert!(std::mem::offset_of!(ZeDeviceProperties, max_mem_alloc_size) == 40);
    const _: () = assert!(std::mem::offset_of!(ZeDeviceProperties, name) == 112);
    const _: () = assert!(std::mem::size_of::<ZeContextDesc>() == 24);
    const _: () = assert!(std::mem::size_of::<ZeDeviceMemAllocDesc>() == 24);
    const _: () = assert!(std::mem::size_of::<ZeCommandQueueDesc>() == 40);

    type ZeInit = unsafe extern "C" fn(u32) -> ZeResult;
    type ZeDriverGet = unsafe extern "C" fn(*mut u32, *mut Handle) -> ZeResult;
    type ZeDeviceGet = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> ZeResult;
    type ZeDeviceGetProperties = unsafe extern "C" fn(Handle, *mut ZeDeviceProperties) -> ZeResult;
    type ZeContextCreate = unsafe extern "C" fn(Handle, *const ZeContextDesc, *mut Handle) -> ZeResult;
    type ZeOneHandle = unsafe extern "C" fn(Handle) -> ZeResult;
    type ZeMemAllocDevice = unsafe extern "C" fn(
        Handle,
        *const ZeDeviceMemAllocDesc,
        usize,
        usize,
        Handle,
        *mut *mut c_void,
    ) -> ZeResult;
    type ZeMemFree = unsafe extern "C" fn(Handle, *mut c_void) -> ZeResult;
    type ZeCommandListCreateImmediate =
        unsafe extern "C" fn(Handle, Handle, *const ZeCommandQueueDesc, *mut Handle) -> ZeResult;
    type ZeCommandListAppendMemoryFill = unsafe extern "C" fn(
        Handle,
        *mut c_void,
        *const c_void,
        usize,
        usize,
        Handle,
        u32,
        *mut Handle,
    ) -> ZeResult;
    type ZeCommandListHostSynchronize = unsafe extern "C" fn(Handle, u64) -> ZeResult;

    /// The entry points the probe calls.
    struct Functions {
        init: ZeInit,
        driver_get: ZeDriverGet,
        device_get: ZeDeviceGet,
        device_get_properties: ZeDeviceGetProperties,
        device_get_status: ZeOneHandle,
        context_create: ZeContextCreate,
        context_destroy: ZeOneHandle,
        mem_alloc_device: ZeMemAllocDevice,
        mem_free: ZeMemFree,
        command_list_create_immediate: ZeCommandListCreateImmediate,
        command_list_destroy: ZeOneHandle,
        command_list_append_memory_fill: ZeCommandListAppendMemoryFill,
        command_list_host_synchronize: ZeCommandListHostSynchronize,
    }

    /// The loaded Level Zero loader. The library is never closed: drivers start threads that may
    /// outlive any point at which closing it would be safe.
    pub struct LevelZero {
        functions: Functions,
        queries: Queries,
        metrics: metrics::MetricFunctions,
    }

    /// The text of the last `dlopen`/`dlsym` error.
    fn last_dl_error() -> String {
        // SAFETY: dlerror returns NULL or a pointer to a NUL-terminated string that stays valid
        // until the next dl* call on this thread; it is copied before any such call.
        let text = unsafe { libc::dlerror() };
        if text.is_null() {
            return "unknown error".to_owned();
        }
        // SAFETY: `text` is non-null and NUL-terminated (see above).
        unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
    }

    /// Resolves `name` in `library` as a function of type `F`.
    ///
    /// # Safety
    /// `F` must be the `unsafe extern "C" fn` type of the symbol's real signature.
    unsafe fn symbol<F: Copy>(library: *mut c_void, name: &CStr) -> Result<F, String> {
        // SAFETY: `library` is a live handle from dlopen and `name` is NUL-terminated.
        let address = unsafe { libc::dlsym(library, name.as_ptr()) };
        if address.is_null() {
            return Err(format!("{}: {}", name.to_string_lossy(), last_dl_error()));
        }
        // SAFETY: a function pointer has the size of a data pointer on the platforms dlsym
        // serves, and the caller guarantees `F` is the symbol's signature.
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address) })
    }

    /// A driver handle.
    #[derive(Debug, Clone, Copy)]
    pub struct Driver(Handle);
    /// A device handle.
    #[derive(Debug, Clone, Copy)]
    pub struct Device(Handle);

    /// What the probe records of a device.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DeviceProperties {
        /// `ze_device_type_t` (1 = GPU).
        pub device_type: u32,
        pub vendor_id: u32,
        pub device_id: u32,
        pub max_mem_alloc_size: u64,
        pub name: String,
    }

    /// Calls `f(count, NULL)` then `f(count, buffer)`, the Level Zero enumeration pattern.
    fn enumerate(f: impl Fn(*mut u32, *mut Handle) -> ZeResult) -> Result<Vec<Handle>, ZeResult> {
        let mut count = 0u32;
        let result = f(&mut count, std::ptr::null_mut());
        if result != ZE_RESULT_SUCCESS {
            return Err(result);
        }
        let mut handles = vec![std::ptr::null_mut(); count as usize];
        let result = f(&mut count, handles.as_mut_ptr());
        if result != ZE_RESULT_SUCCESS {
            return Err(result);
        }
        handles.truncate(count as usize);
        Ok(handles)
    }

    impl LevelZero {
        /// Loads the loader and resolves every entry point; the error is the `dlopen` or `dlsym`
        /// text.
        pub fn load() -> Result<Self, String> {
            let name = c"libze_loader.so.1";
            debug_assert_eq!(name.to_bytes(), LOADER.as_bytes());
            // SAFETY: `name` is NUL-terminated; dlopen runs the library's initialisers, which is
            // what loading the Level Zero loader means.
            let library = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if library.is_null() {
                return Err(last_dl_error());
            }
            // SAFETY: `library` is the live handle from dlopen above, and each function type is the
            // signature `ze_api.h` declares for that symbol.
            let functions = unsafe {
                Functions {
                    init: symbol(library, c"zeInit")?,
                    driver_get: symbol(library, c"zeDriverGet")?,
                    device_get: symbol(library, c"zeDeviceGet")?,
                    device_get_properties: symbol(library, c"zeDeviceGetProperties")?,
                    device_get_status: symbol(library, c"zeDeviceGetStatus")?,
                    context_create: symbol(library, c"zeContextCreate")?,
                    context_destroy: symbol(library, c"zeContextDestroy")?,
                    mem_alloc_device: symbol(library, c"zeMemAllocDevice")?,
                    mem_free: symbol(library, c"zeMemFree")?,
                    command_list_create_immediate: symbol(library, c"zeCommandListCreateImmediate")?,
                    command_list_destroy: symbol(library, c"zeCommandListDestroy")?,
                    command_list_append_memory_fill: symbol(library, c"zeCommandListAppendMemoryFill")?,
                    command_list_host_synchronize: symbol(library, c"zeCommandListHostSynchronize")?,
                }
            };
            // SAFETY: as above; each optional entry point's type is its `ze_api.h`/`zes_api.h`
            // signature.
            let queries = unsafe { Queries::resolve(library) };
            // SAFETY: as above, for the `zet_api.h` entry points.
            let metrics = unsafe { metrics::MetricFunctions::resolve(library) };
            Ok(Self { functions, queries, metrics })
        }

        /// `zeInit(flags)`.
        pub fn init(&self, flags: u32) -> ZeResult {
            // SAFETY: zeInit takes a flag word and may be called more than once.
            unsafe { (self.functions.init)(flags) }
        }

        /// `zeDriverGet`.
        pub fn drivers(&self) -> Result<Vec<Driver>, ZeResult> {
            // SAFETY: `count` points to a live u32 and `handles` is NULL or holds `*count` slots.
            let handles = enumerate(|count, handles| unsafe { (self.functions.driver_get)(count, handles) })?;
            Ok(handles.into_iter().map(Driver).collect())
        }

        /// `zeDeviceGet`.
        pub fn devices(&self, driver: Driver) -> Result<Vec<Device>, ZeResult> {
            // SAFETY: `driver` came from zeDriverGet; the pointers are as for `drivers`.
            let handles =
                enumerate(|count, handles| unsafe { (self.functions.device_get)(driver.0, count, handles) })?;
            Ok(handles.into_iter().map(Device).collect())
        }

        /// `zeDeviceGetProperties`.
        pub fn device_properties(&self, device: Device) -> Result<DeviceProperties, ZeResult> {
            // SAFETY: the struct is plain data for which all-zero bytes is a valid value.
            let mut properties: ZeDeviceProperties = unsafe { std::mem::zeroed() };
            properties.stype = ZE_STRUCTURE_TYPE_DEVICE_PROPERTIES;
            properties.p_next = std::ptr::null_mut();
            // SAFETY: `device` came from zeDeviceGet and `properties` is a writable struct of the
            // header's layout.
            let result = unsafe { (self.functions.device_get_properties)(device.0, &mut properties) };
            if result != ZE_RESULT_SUCCESS {
                return Err(result);
            }
            // The last byte is forced to NUL so a driver that fills the whole array cannot make
            // the read run past it.
            properties.name[ZE_MAX_DEVICE_NAME - 1] = 0;
            // SAFETY: `name` is NUL-terminated within its array (see above).
            let name = unsafe { CStr::from_ptr(properties.name.as_ptr()) }.to_string_lossy().into_owned();
            Ok(DeviceProperties {
                device_type: properties.device_type,
                vendor_id: properties.vendor_id,
                device_id: properties.device_id,
                max_mem_alloc_size: properties.max_mem_alloc_size,
                name,
            })
        }

        /// `zeDeviceGetStatus`.
        pub fn device_status(&self, device: Device) -> ZeResult {
            // SAFETY: `device` came from zeDeviceGet.
            unsafe { (self.functions.device_get_status)(device.0) }
        }

        /// `zeContextCreate` with default flags.
        pub fn create_context(&self, driver: Driver) -> Result<Context<'_>, ZeResult> {
            let desc =
                ZeContextDesc { stype: ZE_STRUCTURE_TYPE_CONTEXT_DESC, p_next: std::ptr::null(), flags: 0 };
            let mut handle: Handle = std::ptr::null_mut();
            // SAFETY: `driver` came from zeDriverGet, `desc` and `handle` are live for the call.
            let result = unsafe { (self.functions.context_create)(driver.0, &desc, &mut handle) };
            if result != ZE_RESULT_SUCCESS {
                return Err(result);
            }
            Ok(Context { ze: self, handle })
        }
    }

    /// A context; destroyed on drop.
    pub struct Context<'a> {
        ze: &'a LevelZero,
        handle: Handle,
    }

    impl Context<'_> {
        /// `zeMemAllocDevice` of `size` bytes from the device's memory ordinal 0.
        pub fn alloc_device(
            &self,
            device: Device,
            size: usize,
            alignment: usize,
        ) -> Result<DeviceMemory<'_>, ZeResult> {
            let desc = ZeDeviceMemAllocDesc {
                stype: ZE_STRUCTURE_TYPE_DEVICE_MEM_ALLOC_DESC,
                p_next: std::ptr::null(),
                flags: 0,
                ordinal: 0,
            };
            let mut pointer: *mut c_void = std::ptr::null_mut();
            // SAFETY: the context and device handles are live, `desc` and `pointer` are live for
            // the call.
            let result = unsafe {
                (self.ze.functions.mem_alloc_device)(
                    self.handle,
                    &desc,
                    size,
                    alignment,
                    device.0,
                    &mut pointer,
                )
            };
            if result != ZE_RESULT_SUCCESS {
                return Err(result);
            }
            Ok(DeviceMemory { context: self, pointer, size })
        }

        /// `zeCommandListCreateImmediate` on queue group `ordinal`, index 0, asynchronous.
        pub fn create_immediate_list(
            &self,
            device: Device,
            ordinal: u32,
        ) -> Result<ImmediateList<'_>, ZeResult> {
            let desc = ZeCommandQueueDesc {
                stype: ZE_STRUCTURE_TYPE_COMMAND_QUEUE_DESC,
                p_next: std::ptr::null(),
                ordinal,
                index: 0,
                flags: 0,
                mode: ZE_COMMAND_QUEUE_MODE_ASYNCHRONOUS,
                priority: ZE_COMMAND_QUEUE_PRIORITY_NORMAL,
            };
            let mut handle: Handle = std::ptr::null_mut();
            // SAFETY: the context and device handles are live, `desc` and `handle` are live for
            // the call.
            let result = unsafe {
                (self.ze.functions.command_list_create_immediate)(self.handle, device.0, &desc, &mut handle)
            };
            if result != ZE_RESULT_SUCCESS {
                return Err(result);
            }
            Ok(ImmediateList { context: self, handle })
        }
    }

    impl Drop for Context<'_> {
        fn drop(&mut self) {
            // SAFETY: the handle came from zeContextCreate; every object made from it borrows it,
            // so they are gone (or forgotten) by now.
            unsafe { (self.ze.functions.context_destroy)(self.handle) };
        }
    }

    /// A device allocation; freed on drop.
    pub struct DeviceMemory<'c> {
        context: &'c Context<'c>,
        pointer: *mut c_void,
        size: usize,
    }

    impl Drop for DeviceMemory<'_> {
        fn drop(&mut self) {
            // SAFETY: the pointer came from zeMemAllocDevice on this context.
            unsafe { (self.context.ze.functions.mem_free)(self.context.handle, self.pointer) };
        }
    }

    /// An immediate command list; destroyed on drop.
    pub struct ImmediateList<'c> {
        context: &'c Context<'c>,
        handle: Handle,
    }

    impl ImmediateList<'_> {
        /// `zeCommandListAppendMemoryFill` of all of `memory` with the byte [`FILL_PATTERN`], no
        /// events.
        pub fn fill(&self, memory: &DeviceMemory<'_>) -> ZeResult {
            // SAFETY: the list and the allocation are live and belong to the same context; the
            // pattern is a static, so it outlives the fill however late the device executes it.
            unsafe {
                (self.context.ze.functions.command_list_append_memory_fill)(
                    self.handle,
                    memory.pointer,
                    (&raw const FILL_PATTERN).cast::<c_void>(),
                    1,
                    memory.size,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                )
            }
        }

        /// `zeCommandListHostSynchronize` with a timeout in nanoseconds.
        pub fn host_synchronize(&self, timeout_ns: u64) -> ZeResult {
            // SAFETY: the list handle is live.
            unsafe { (self.context.ze.functions.command_list_host_synchronize)(self.handle, timeout_ns) }
        }
    }

    impl Drop for ImmediateList<'_> {
        fn drop(&mut self) {
            // SAFETY: the handle came from zeCommandListCreateImmediate on this context.
            unsafe { (self.context.ze.functions.command_list_destroy)(self.handle) };
        }
    }

    // ---- read-only queries: core properties and Sysman ----------------------------------------
    //
    // These entry points are resolved one by one: an older loader that lacks one still runs the
    // rest, and the wrapper returns [`ZE_RESULT_MISSING_ENTRY_POINT`] instead.

    /// Returned by a wrapper whose entry point the loader does not export. Not a `ze_result_t`
    /// value: those stop at `0x7fffffff`.
    pub const ZE_RESULT_MISSING_ENTRY_POINT: ZeResult = u32::MAX;
    /// `ZE_COMMAND_QUEUE_GROUP_PROPERTY_FLAG_COMPUTE`.
    pub const QUEUE_GROUP_COMPUTE: u32 = 1;
    /// `ZE_COMMAND_QUEUE_GROUP_PROPERTY_FLAG_COPY`.
    pub const QUEUE_GROUP_COPY: u32 = 2;

    const ZE_STRUCTURE_TYPE_DRIVER_PROPERTIES: u32 = 0x1;
    const ZE_STRUCTURE_TYPE_COMMAND_QUEUE_GROUP_PROPERTIES: u32 = 0x6;
    const ZE_STRUCTURE_TYPE_DEVICE_MEMORY_PROPERTIES: u32 = 0x7;
    const ZE_STRUCTURE_TYPE_PCI_EXT_PROPERTIES: u32 = 0x1_0008;
    const ZE_STRUCTURE_TYPE_DEVICE_IP_VERSION_EXT: u32 = 0x1_000f;
    const ZES_STRUCTURE_TYPE_PCI_PROPERTIES: u32 = 0x2;
    const ZES_STRUCTURE_TYPE_FIRMWARE_PROPERTIES: u32 = 0x8;
    const ZES_STRUCTURE_TYPE_FREQ_PROPERTIES: u32 = 0x9;
    const ZES_STRUCTURE_TYPE_MEM_PROPERTIES: u32 = 0xb;
    const ZES_STRUCTURE_TYPE_TEMP_PROPERTIES: u32 = 0x14;
    const ZES_STRUCTURE_TYPE_DEVICE_STATE: u32 = 0x15;
    const ZES_STRUCTURE_TYPE_PCI_STATE: u32 = 0x17;
    const ZES_STRUCTURE_TYPE_FREQ_STATE: u32 = 0x1b;
    const ZES_STRUCTURE_TYPE_MEM_STATE: u32 = 0x1e;
    const ZES_STRING_PROPERTY_SIZE: usize = 64;

    /// `ze_driver_properties_t`. The UUID is read but never reported.
    #[repr(C)]
    struct ZeDriverProperties {
        stype: u32,
        p_next: *mut c_void,
        uuid: [u8; 16],
        driver_version: u32,
    }

    /// `ze_device_ip_version_ext_t`, chained to `ze_device_properties_t`.
    #[repr(C)]
    struct ZeDeviceIpVersionExt {
        stype: u32,
        p_next: *const c_void,
        ip_version: u32,
    }

    /// `ze_pci_address_ext_t` and `zes_pci_address_t`.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct PciAddress {
        pub domain: u32,
        pub bus: u32,
        pub device: u32,
        pub function: u32,
    }

    /// `ze_pci_speed_ext_t` and `zes_pci_speed_t`; -1 is unknown.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct PciSpeed {
        pub generation: i32,
        pub width: i32,
        pub max_bandwidth: i64,
    }

    /// `ze_pci_ext_properties_t`.
    #[repr(C)]
    struct ZePciExtProperties {
        stype: u32,
        p_next: *mut c_void,
        address: PciAddress,
        max_speed: PciSpeed,
    }

    /// `ze_device_memory_properties_t`.
    #[repr(C)]
    struct ZeDeviceMemoryProperties {
        stype: u32,
        p_next: *mut c_void,
        flags: u32,
        max_clock_rate: u32,
        max_bus_width: u32,
        total_size: u64,
        name: [c_char; ZE_MAX_DEVICE_NAME],
    }

    /// `ze_command_queue_group_properties_t`.
    #[repr(C)]
    struct ZeCommandQueueGroupProperties {
        stype: u32,
        p_next: *mut c_void,
        flags: u32,
        max_memory_fill_pattern_size: usize,
        num_queues: u32,
    }

    /// `zes_device_state_t`.
    #[repr(C)]
    struct ZesDeviceState {
        stype: u32,
        p_next: *const c_void,
        reset: u32,
        repaired: u32,
    }

    /// `zes_pci_properties_t`.
    #[repr(C)]
    struct ZesPciProperties {
        stype: u32,
        p_next: *mut c_void,
        address: PciAddress,
        max_speed: PciSpeed,
        have_bandwidth_counters: u8,
        have_packet_counters: u8,
        have_replay_counters: u8,
    }

    /// `zes_pci_state_t`.
    #[repr(C)]
    struct ZesPciState {
        stype: u32,
        p_next: *const c_void,
        status: u32,
        quality_issues: u32,
        stability_issues: u32,
        speed: PciSpeed,
    }

    /// `zes_firmware_properties_t`.
    #[repr(C)]
    struct ZesFirmwareProperties {
        stype: u32,
        p_next: *mut c_void,
        on_subdevice: u8,
        subdevice_id: u32,
        can_control: u8,
        name: [c_char; ZES_STRING_PROPERTY_SIZE],
        version: [c_char; ZES_STRING_PROPERTY_SIZE],
    }

    /// `zes_freq_properties_t`.
    #[repr(C)]
    struct ZesFreqProperties {
        stype: u32,
        p_next: *mut c_void,
        domain: u32,
        on_subdevice: u8,
        subdevice_id: u32,
        can_control: u8,
        is_throttle_event_supported: u8,
        min: f64,
        max: f64,
    }

    /// `zes_freq_state_t`.
    #[repr(C)]
    struct ZesFreqState {
        stype: u32,
        p_next: *const c_void,
        current_voltage: f64,
        request: f64,
        tdp: f64,
        efficient: f64,
        actual: f64,
        throttle_reasons: u32,
    }

    /// `zes_mem_properties_t`.
    #[repr(C)]
    struct ZesMemProperties {
        stype: u32,
        p_next: *mut c_void,
        memory_type: u32,
        on_subdevice: u8,
        subdevice_id: u32,
        location: u32,
        physical_size: u64,
        bus_width: i32,
        num_channels: i32,
    }

    /// `zes_mem_state_t`.
    #[repr(C)]
    struct ZesMemState {
        stype: u32,
        p_next: *const c_void,
        health: u32,
        free: u64,
        size: u64,
    }

    /// `zes_temp_properties_t`.
    #[repr(C)]
    struct ZesTempProperties {
        stype: u32,
        p_next: *mut c_void,
        sensor_type: u32,
        on_subdevice: u8,
        subdevice_id: u32,
        max_temperature: f64,
        is_critical_temp_supported: u8,
        is_threshold1_supported: u8,
        is_threshold2_supported: u8,
    }

    // Sizes and offsets of the x86-64 layouts, as a C program built against the Level Zero 1.34
    // headers prints them.
    const _: () = assert!(std::mem::size_of::<ZeDriverProperties>() == 40);
    const _: () = assert!(std::mem::offset_of!(ZeDriverProperties, driver_version) == 32);
    const _: () = assert!(std::mem::size_of::<ZeDeviceIpVersionExt>() == 24);
    const _: () = assert!(std::mem::offset_of!(ZeDeviceIpVersionExt, ip_version) == 16);
    const _: () = assert!(std::mem::size_of::<ZePciExtProperties>() == 48);
    const _: () = assert!(std::mem::offset_of!(ZePciExtProperties, max_speed) == 32);
    const _: () = assert!(std::mem::size_of::<ZeDeviceMemoryProperties>() == 296);
    const _: () = assert!(std::mem::offset_of!(ZeDeviceMemoryProperties, total_size) == 32);
    const _: () = assert!(std::mem::offset_of!(ZeDeviceMemoryProperties, name) == 40);
    const _: () = assert!(std::mem::size_of::<ZeCommandQueueGroupProperties>() == 40);
    const _: () = assert!(std::mem::offset_of!(ZeCommandQueueGroupProperties, num_queues) == 32);
    const _: () = assert!(std::mem::size_of::<ZesDeviceState>() == 24);
    const _: () = assert!(std::mem::offset_of!(ZesDeviceState, repaired) == 20);
    const _: () = assert!(std::mem::size_of::<ZesPciProperties>() == 56);
    const _: () = assert!(std::mem::offset_of!(ZesPciProperties, have_replay_counters) == 50);
    const _: () = assert!(std::mem::size_of::<ZesPciState>() == 48);
    const _: () = assert!(std::mem::offset_of!(ZesPciState, speed) == 32);
    const _: () = assert!(std::mem::size_of::<ZesFirmwareProperties>() == 160);
    const _: () = assert!(std::mem::offset_of!(ZesFirmwareProperties, name) == 25);
    const _: () = assert!(std::mem::offset_of!(ZesFirmwareProperties, version) == 89);
    const _: () = assert!(std::mem::size_of::<ZesFreqProperties>() == 48);
    const _: () = assert!(std::mem::offset_of!(ZesFreqProperties, min) == 32);
    const _: () = assert!(std::mem::size_of::<ZesFreqState>() == 64);
    const _: () = assert!(std::mem::offset_of!(ZesFreqState, actual) == 48);
    const _: () = assert!(std::mem::offset_of!(ZesFreqState, throttle_reasons) == 56);
    const _: () = assert!(std::mem::size_of::<ZesMemProperties>() == 48);
    const _: () = assert!(std::mem::offset_of!(ZesMemProperties, physical_size) == 32);
    const _: () = assert!(std::mem::offset_of!(ZesMemProperties, num_channels) == 44);
    const _: () = assert!(std::mem::size_of::<ZesMemState>() == 40);
    const _: () = assert!(std::mem::offset_of!(ZesMemState, size) == 32);
    const _: () = assert!(std::mem::size_of::<ZesTempProperties>() == 48);
    const _: () = assert!(std::mem::offset_of!(ZesTempProperties, max_temperature) == 32);
    const _: () = assert!(std::mem::offset_of!(ZesTempProperties, is_threshold2_supported) == 42);

    /// `f(handle, count, buffer)`: zeDeviceGet, zeDeviceGetSubDevices and the Sysman `Enum`
    /// functions.
    type ZeEnumerate = unsafe extern "C" fn(Handle, *mut u32, *mut Handle) -> ZeResult;
    /// `f(handle, out)`: every query that fills one struct.
    type ZeGet<T> = unsafe extern "C" fn(Handle, *mut T) -> ZeResult;
    /// `f(handle, count, array)`: the queries that fill an array of structs.
    type ZeGetArray<T> = unsafe extern "C" fn(Handle, *mut u32, *mut T) -> ZeResult;

    /// The read-only entry points, each optional.
    struct Queries {
        driver_get_api_version: Option<ZeGet<u32>>,
        driver_get_properties: Option<ZeGet<ZeDriverProperties>>,
        device_get_properties: Option<ZeGet<ZeDeviceProperties>>,
        device_get_sub_devices: Option<ZeEnumerate>,
        device_get_memory_properties: Option<ZeGetArray<ZeDeviceMemoryProperties>>,
        device_get_command_queue_group_properties: Option<ZeGetArray<ZeCommandQueueGroupProperties>>,
        device_pci_get_properties_ext: Option<ZeGet<ZePciExtProperties>>,
        zes_init: Option<ZeInit>,
        zes_driver_get: Option<ZeDriverGet>,
        zes_device_get: Option<ZeEnumerate>,
        zes_device_get_state: Option<ZeGet<ZesDeviceState>>,
        zes_device_pci_get_properties: Option<ZeGet<ZesPciProperties>>,
        zes_device_pci_get_state: Option<ZeGet<ZesPciState>>,
        zes_device_enum_firmwares: Option<ZeEnumerate>,
        zes_firmware_get_properties: Option<ZeGet<ZesFirmwareProperties>>,
        zes_device_enum_frequency_domains: Option<ZeEnumerate>,
        zes_frequency_get_properties: Option<ZeGet<ZesFreqProperties>>,
        zes_frequency_get_state: Option<ZeGet<ZesFreqState>>,
        zes_device_enum_memory_modules: Option<ZeEnumerate>,
        zes_memory_get_properties: Option<ZeGet<ZesMemProperties>>,
        zes_memory_get_state: Option<ZeGet<ZesMemState>>,
        zes_device_enum_temperature_sensors: Option<ZeEnumerate>,
        zes_temperature_get_properties: Option<ZeGet<ZesTempProperties>>,
        zes_temperature_get_state: Option<ZeGet<f64>>,
    }

    impl Queries {
        /// Resolves every entry point that `library` exports.
        ///
        /// # Safety
        /// `library` must be a live handle of the Level Zero loader, whose symbols have the
        /// signatures the field types give.
        unsafe fn resolve(library: *mut c_void) -> Self {
            /// [`symbol`], absent instead of an error.
            ///
            /// # Safety
            /// As for [`symbol`].
            unsafe fn optional<F: Copy>(library: *mut c_void, name: &CStr) -> Option<F> {
                // SAFETY: forwarded from the caller.
                unsafe { symbol(library, name) }.ok()
            }
            // SAFETY: `library` is live and each field type is the symbol's signature (caller).
            unsafe {
                Self {
                    driver_get_api_version: optional(library, c"zeDriverGetApiVersion"),
                    driver_get_properties: optional(library, c"zeDriverGetProperties"),
                    device_get_properties: optional(library, c"zeDeviceGetProperties"),
                    device_get_sub_devices: optional(library, c"zeDeviceGetSubDevices"),
                    device_get_memory_properties: optional(library, c"zeDeviceGetMemoryProperties"),
                    device_get_command_queue_group_properties: optional(
                        library,
                        c"zeDeviceGetCommandQueueGroupProperties",
                    ),
                    device_pci_get_properties_ext: optional(library, c"zeDevicePciGetPropertiesExt"),
                    zes_init: optional(library, c"zesInit"),
                    zes_driver_get: optional(library, c"zesDriverGet"),
                    zes_device_get: optional(library, c"zesDeviceGet"),
                    zes_device_get_state: optional(library, c"zesDeviceGetState"),
                    zes_device_pci_get_properties: optional(library, c"zesDevicePciGetProperties"),
                    zes_device_pci_get_state: optional(library, c"zesDevicePciGetState"),
                    zes_device_enum_firmwares: optional(library, c"zesDeviceEnumFirmwares"),
                    zes_firmware_get_properties: optional(library, c"zesFirmwareGetProperties"),
                    zes_device_enum_frequency_domains: optional(library, c"zesDeviceEnumFrequencyDomains"),
                    zes_frequency_get_properties: optional(library, c"zesFrequencyGetProperties"),
                    zes_frequency_get_state: optional(library, c"zesFrequencyGetState"),
                    zes_device_enum_memory_modules: optional(library, c"zesDeviceEnumMemoryModules"),
                    zes_memory_get_properties: optional(library, c"zesMemoryGetProperties"),
                    zes_memory_get_state: optional(library, c"zesMemoryGetState"),
                    zes_device_enum_temperature_sensors: optional(
                        library,
                        c"zesDeviceEnumTemperatureSensors",
                    ),
                    zes_temperature_get_properties: optional(library, c"zesTemperatureGetProperties"),
                    zes_temperature_get_state: optional(library, c"zesTemperatureGetState"),
                }
            }
        }
    }

    /// `Ok(())` for `ZE_RESULT_SUCCESS`, else the code.
    fn succeeded(result: ZeResult) -> Result<(), ZeResult> {
        (result == ZE_RESULT_SUCCESS).then_some(()).ok_or(result)
    }

    /// An all-zero `T` with its leading `u32` (the `stype`) set when `stype` is given.
    ///
    /// # Safety
    /// `T` must be plain data for which all-zero bytes is valid, starting with a `u32` when
    /// `stype` is given.
    unsafe fn zeroed_with_stype<T>(stype: Option<u32>) -> T {
        // SAFETY: the caller guarantees all-zero bytes is a valid `T`.
        let mut value: T = unsafe { std::mem::zeroed() };
        if let Some(stype) = stype {
            // SAFETY: the caller guarantees `T` starts with a `u32`.
            unsafe { (&raw mut value).cast::<u32>().write(stype) };
        }
        value
    }

    /// Calls `f(handle, &mut value)` on a [`zeroed_with_stype`] value.
    ///
    /// # Safety
    /// As for [`zeroed_with_stype`], and `handle` must be a live handle of the kind `f` takes.
    unsafe fn get_one<T>(f: Option<ZeGet<T>>, handle: Handle, stype: Option<u32>) -> Result<T, ZeResult> {
        let f = f.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        // SAFETY: forwarded from the caller.
        let mut value: T = unsafe { zeroed_with_stype(stype) };
        // SAFETY: `handle` is live (caller) and `value` is a writable `T`.
        succeeded(unsafe { f(handle, &raw mut value) })?;
        Ok(value)
    }

    /// The enumeration pattern of [`enumerate`] for an optional entry point.
    ///
    /// # Safety
    /// `handle` must be a live handle of the kind `f` takes.
    unsafe fn enumerate_with(f: Option<ZeEnumerate>, handle: Handle) -> Result<Vec<Handle>, ZeResult> {
        let f = f.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        // SAFETY: `handle` is live (caller); `count` and `handles` are as `enumerate` passes them.
        enumerate(|count, handles| unsafe { f(handle, count, handles) })
    }

    /// The array query pattern: the count, then that many structs with their stype set.
    ///
    /// # Safety
    /// As for [`get_one`], with `T` starting with a `u32` stype.
    unsafe fn get_array<T>(f: Option<ZeGetArray<T>>, handle: Handle, stype: u32) -> Result<Vec<T>, ZeResult> {
        let f = f.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let mut count = 0u32;
        // SAFETY: `handle` is live (caller); a NULL array asks for the count only.
        succeeded(unsafe { f(handle, &raw mut count, std::ptr::null_mut()) })?;
        // SAFETY: forwarded from the caller.
        let mut values: Vec<T> = (0..count).map(|_| unsafe { zeroed_with_stype(Some(stype)) }).collect();
        // SAFETY: `values` holds `count` writable structs.
        succeeded(unsafe { f(handle, &raw mut count, values.as_mut_ptr()) })?;
        values.truncate(count as usize);
        Ok(values)
    }

    /// A C string array that is NUL-terminated, or full, as text.
    fn c_text(chars: &[c_char]) -> String {
        // SAFETY: `c_char` and `u8` have the same size and alignment and every bit pattern is
        // valid for both, so the slice may be viewed as bytes for its whole length.
        let bytes = unsafe { std::slice::from_raw_parts(chars.as_ptr().cast::<u8>(), chars.len()) };
        CStr::from_bytes_until_nul(bytes)
            .map_or_else(|_| String::from_utf8_lossy(bytes), CStr::to_string_lossy)
            .into_owned()
    }

    /// The sub-device id when a Sysman component sits on one.
    fn on_subdevice(flag: u8, id: u32) -> Option<u32> {
        (flag != 0).then_some(id)
    }

    /// Every field of `ze_device_properties_t` the enumeration reports.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DeviceDetails {
        pub base: DeviceProperties,
        /// `ze_device_property_flags_t`.
        pub flags: u32,
        pub subdevice_id: u32,
        /// MHz.
        pub core_clock_rate: u32,
        pub max_hardware_contexts: u32,
        pub num_threads_per_eu: u32,
        pub physical_eu_simd_width: u32,
        pub num_eus_per_subslice: u32,
        pub num_subslices_per_slice: u32,
        pub num_slices: u32,
    }

    /// One `ze_device_memory_properties_t`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MemoryProperties {
        pub name: String,
        pub total_size: u64,
        /// MHz.
        pub max_clock_rate: u32,
        /// Bits.
        pub max_bus_width: u32,
    }

    /// One `ze_command_queue_group_properties_t`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct QueueGroup {
        /// `ze_command_queue_group_property_flags_t`.
        pub flags: u32,
        pub num_queues: u32,
    }

    /// A Sysman driver handle.
    #[derive(Debug, Clone, Copy)]
    pub struct SysmanDriver(Handle);
    /// A Sysman device handle.
    #[derive(Debug, Clone, Copy)]
    pub struct SysmanDevice(Handle);

    /// `zes_device_state_t`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct DeviceState {
        /// `zes_reset_reason_flags_t`.
        pub reset_reasons: u32,
        /// `zes_repair_status_t`.
        pub repaired: u32,
    }

    /// `zes_pci_state_t`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PciState {
        /// `zes_pci_link_status_t`.
        pub status: u32,
        pub quality_issues: u32,
        pub stability_issues: u32,
        pub speed: PciSpeed,
    }

    /// A firmware as Sysman names it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Firmware {
        pub name: String,
        pub version: String,
        pub subdevice: Option<u32>,
    }

    /// `zes_freq_state_t`, in MHz; negative is unknown.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct FrequencyState {
        pub request: f64,
        pub tdp: f64,
        pub efficient: f64,
        pub actual: f64,
        /// `zes_freq_throttle_reason_flags_t`.
        pub throttle_reasons: u32,
    }

    /// A frequency domain and its current state.
    #[derive(Debug, Clone, PartialEq)]
    pub struct FrequencyDomain {
        /// `zes_freq_domain_t`.
        pub domain: u32,
        pub subdevice: Option<u32>,
        pub min: f64,
        pub max: f64,
        pub state: Result<FrequencyState, ZeResult>,
    }

    /// `zes_mem_state_t`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemoryState {
        /// `zes_mem_health_t`.
        pub health: u32,
        pub free: u64,
        pub size: u64,
    }

    /// A memory module and its current state.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct MemoryModule {
        /// `zes_mem_type_t`.
        pub memory_type: u32,
        /// `zes_mem_loc_t`.
        pub location: u32,
        pub subdevice: Option<u32>,
        pub physical_size: u64,
        pub bus_width: i32,
        pub channels: i32,
        pub state: Result<MemoryState, ZeResult>,
    }

    /// A temperature sensor and its current reading in degrees Celsius.
    #[derive(Debug, Clone, PartialEq)]
    pub struct TemperatureSensor {
        /// `zes_temp_sensors_t`.
        pub sensor: u32,
        pub subdevice: Option<u32>,
        pub max: f64,
        pub current: Result<f64, ZeResult>,
    }

    impl LevelZero {
        /// `zeDriverGetApiVersion`: `ZE_MAKE_VERSION(major, minor)`.
        pub fn driver_api_version(&self, driver: Driver) -> Result<u32, ZeResult> {
            // SAFETY: `u32` is plain data; `driver` came from zeDriverGet.
            unsafe { get_one(self.queries.driver_get_api_version, driver.0, None) }
        }

        /// `zeDriverGetProperties`: the driver version (the UUID is not returned).
        pub fn driver_version(&self, driver: Driver) -> Result<u32, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `driver` came from
            // zeDriverGet.
            unsafe {
                get_one(
                    self.queries.driver_get_properties,
                    driver.0,
                    Some(ZE_STRUCTURE_TYPE_DRIVER_PROPERTIES),
                )
            }
            .map(|properties| properties.driver_version)
        }

        /// `zeDeviceGetProperties` with every field the enumeration reports.
        pub fn device_details(&self, device: Device) -> Result<DeviceDetails, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` came from
            // zeDeviceGet or zeDeviceGetSubDevices.
            let raw: ZeDeviceProperties = unsafe {
                get_one(
                    self.queries.device_get_properties,
                    device.0,
                    Some(ZE_STRUCTURE_TYPE_DEVICE_PROPERTIES),
                )
            }?;
            Ok(DeviceDetails {
                base: DeviceProperties {
                    device_type: raw.device_type,
                    vendor_id: raw.vendor_id,
                    device_id: raw.device_id,
                    max_mem_alloc_size: raw.max_mem_alloc_size,
                    name: c_text(&raw.name),
                },
                flags: raw.flags,
                subdevice_id: raw.subdevice_id,
                core_clock_rate: raw.core_clock_rate,
                max_hardware_contexts: raw.max_hardware_contexts,
                num_threads_per_eu: raw.num_threads_per_eu,
                physical_eu_simd_width: raw.physical_eu_simd_width,
                num_eus_per_subslice: raw.num_eus_per_subslice,
                num_subslices_per_slice: raw.num_subslices_per_slice,
                num_slices: raw.num_slices,
            })
        }

        /// The IP version, from `ze_device_ip_version_ext_t` chained to `zeDeviceGetProperties`.
        pub fn device_ip_version(&self, device: Device) -> Result<u32, ZeResult> {
            let f = self.queries.device_get_properties.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
            let mut ip = ZeDeviceIpVersionExt {
                stype: ZE_STRUCTURE_TYPE_DEVICE_IP_VERSION_EXT,
                p_next: std::ptr::null(),
                ip_version: 0,
            };
            // SAFETY: the struct is plain data with a leading stype.
            let mut properties: ZeDeviceProperties =
                unsafe { zeroed_with_stype(Some(ZE_STRUCTURE_TYPE_DEVICE_PROPERTIES)) };
            properties.p_next = (&raw mut ip).cast::<c_void>();
            // SAFETY: `device` is live; `properties` and the chained `ip` are writable and live for
            // the call.
            succeeded(unsafe { f(device.0, &raw mut properties) })?;
            Ok(ip.ip_version)
        }

        /// `zeDevicePciGetPropertiesExt`: the PCI address and fastest link of the device.
        pub fn device_pci(&self, device: Device) -> Result<(PciAddress, PciSpeed), ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` is live.
            let raw: ZePciExtProperties = unsafe {
                get_one(
                    self.queries.device_pci_get_properties_ext,
                    device.0,
                    Some(ZE_STRUCTURE_TYPE_PCI_EXT_PROPERTIES),
                )
            }?;
            Ok((raw.address, raw.max_speed))
        }

        /// `zeDeviceGetSubDevices`.
        pub fn sub_devices(&self, device: Device) -> Result<Vec<Device>, ZeResult> {
            // SAFETY: `device` is live.
            let handles = unsafe { enumerate_with(self.queries.device_get_sub_devices, device.0) }?;
            Ok(handles.into_iter().map(Device).collect())
        }

        /// `zeDeviceGetMemoryProperties`.
        pub fn memory_properties(&self, device: Device) -> Result<Vec<MemoryProperties>, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` is live.
            let raw = unsafe {
                get_array(
                    self.queries.device_get_memory_properties,
                    device.0,
                    ZE_STRUCTURE_TYPE_DEVICE_MEMORY_PROPERTIES,
                )
            }?;
            Ok(raw
                .iter()
                .map(|memory| MemoryProperties {
                    name: c_text(&memory.name),
                    total_size: memory.total_size,
                    max_clock_rate: memory.max_clock_rate,
                    max_bus_width: memory.max_bus_width,
                })
                .collect())
        }

        /// `zeDeviceGetCommandQueueGroupProperties`, in ordinal order.
        pub fn queue_groups(&self, device: Device) -> Result<Vec<QueueGroup>, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` is live.
            let raw = unsafe {
                get_array(
                    self.queries.device_get_command_queue_group_properties,
                    device.0,
                    ZE_STRUCTURE_TYPE_COMMAND_QUEUE_GROUP_PROPERTIES,
                )
            }?;
            Ok(raw
                .iter()
                .map(|group| QueueGroup { flags: group.flags, num_queues: group.num_queues })
                .collect())
        }

        /// `zesInit(flags)`.
        #[must_use]
        pub fn sysman_init(&self, flags: u32) -> ZeResult {
            // SAFETY: zesInit takes a flag word and may be called more than once.
            self.queries.zes_init.map_or(ZE_RESULT_MISSING_ENTRY_POINT, |f| unsafe { f(flags) })
        }

        /// `zesDriverGet`.
        pub fn sysman_drivers(&self) -> Result<Vec<SysmanDriver>, ZeResult> {
            let f = self.queries.zes_driver_get.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
            // SAFETY: `count` points to a live u32 and `handles` is NULL or holds `*count` slots.
            let handles = enumerate(|count, handles| unsafe { f(count, handles) })?;
            Ok(handles.into_iter().map(SysmanDriver).collect())
        }

        /// `zesDeviceGet`.
        pub fn sysman_devices(&self, driver: SysmanDriver) -> Result<Vec<SysmanDevice>, ZeResult> {
            // SAFETY: `driver` came from zesDriverGet.
            let handles = unsafe { enumerate_with(self.queries.zes_device_get, driver.0) }?;
            Ok(handles.into_iter().map(SysmanDevice).collect())
        }

        /// `zesDevicePciGetProperties`: the PCI address of a Sysman device.
        pub fn sysman_pci_address(&self, device: SysmanDevice) -> Result<PciAddress, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` came from zesDeviceGet.
            let raw: ZesPciProperties = unsafe {
                get_one(
                    self.queries.zes_device_pci_get_properties,
                    device.0,
                    Some(ZES_STRUCTURE_TYPE_PCI_PROPERTIES),
                )
            }?;
            Ok(raw.address)
        }

        /// `zesDeviceGetState`.
        pub fn sysman_state(&self, device: SysmanDevice) -> Result<DeviceState, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` came from zesDeviceGet.
            let raw: ZesDeviceState = unsafe {
                get_one(self.queries.zes_device_get_state, device.0, Some(ZES_STRUCTURE_TYPE_DEVICE_STATE))
            }?;
            Ok(DeviceState { reset_reasons: raw.reset, repaired: raw.repaired })
        }

        /// `zesDevicePciGetState`.
        pub fn sysman_pci_state(&self, device: SysmanDevice) -> Result<PciState, ZeResult> {
            // SAFETY: the struct is plain data with a leading stype; `device` came from zesDeviceGet.
            let raw: ZesPciState = unsafe {
                get_one(self.queries.zes_device_pci_get_state, device.0, Some(ZES_STRUCTURE_TYPE_PCI_STATE))
            }?;
            Ok(PciState {
                status: raw.status,
                quality_issues: raw.quality_issues,
                stability_issues: raw.stability_issues,
                speed: raw.speed,
            })
        }

        /// `zesDeviceEnumFirmwares` and the properties of each.
        pub fn sysman_firmwares(
            &self,
            device: SysmanDevice,
        ) -> Result<Vec<Result<Firmware, ZeResult>>, ZeResult> {
            // SAFETY: `device` came from zesDeviceGet.
            let handles = unsafe { enumerate_with(self.queries.zes_device_enum_firmwares, device.0) }?;
            Ok(handles
                .into_iter()
                .map(|handle| {
                    // SAFETY: the struct is plain data with a leading stype; `handle` came from the
                    // enumeration above.
                    let raw: ZesFirmwareProperties = unsafe {
                        get_one(
                            self.queries.zes_firmware_get_properties,
                            handle,
                            Some(ZES_STRUCTURE_TYPE_FIRMWARE_PROPERTIES),
                        )
                    }?;
                    Ok(Firmware {
                        name: c_text(&raw.name),
                        version: c_text(&raw.version),
                        subdevice: on_subdevice(raw.on_subdevice, raw.subdevice_id),
                    })
                })
                .collect())
        }

        /// `zesDeviceEnumFrequencyDomains`, the properties and the state of each.
        pub fn sysman_frequencies(
            &self,
            device: SysmanDevice,
        ) -> Result<Vec<Result<FrequencyDomain, ZeResult>>, ZeResult> {
            // SAFETY: `device` came from zesDeviceGet.
            let handles =
                unsafe { enumerate_with(self.queries.zes_device_enum_frequency_domains, device.0) }?;
            Ok(handles
                .into_iter()
                .map(|handle| {
                    // SAFETY: the structs are plain data with a leading stype; `handle` came from
                    // the enumeration above.
                    let properties: ZesFreqProperties = unsafe {
                        get_one(
                            self.queries.zes_frequency_get_properties,
                            handle,
                            Some(ZES_STRUCTURE_TYPE_FREQ_PROPERTIES),
                        )
                    }?;
                    // SAFETY: as above.
                    let state: Result<ZesFreqState, ZeResult> = unsafe {
                        get_one(
                            self.queries.zes_frequency_get_state,
                            handle,
                            Some(ZES_STRUCTURE_TYPE_FREQ_STATE),
                        )
                    };
                    Ok(FrequencyDomain {
                        domain: properties.domain,
                        subdevice: on_subdevice(properties.on_subdevice, properties.subdevice_id),
                        min: properties.min,
                        max: properties.max,
                        state: state.map(|state| FrequencyState {
                            request: state.request,
                            tdp: state.tdp,
                            efficient: state.efficient,
                            actual: state.actual,
                            throttle_reasons: state.throttle_reasons,
                        }),
                    })
                })
                .collect())
        }

        /// `zesDeviceEnumMemoryModules`, the properties and the state of each.
        pub fn sysman_memory(
            &self,
            device: SysmanDevice,
        ) -> Result<Vec<Result<MemoryModule, ZeResult>>, ZeResult> {
            // SAFETY: `device` came from zesDeviceGet.
            let handles = unsafe { enumerate_with(self.queries.zes_device_enum_memory_modules, device.0) }?;
            Ok(handles
                .into_iter()
                .map(|handle| {
                    // SAFETY: the structs are plain data with a leading stype; `handle` came from
                    // the enumeration above.
                    let properties: ZesMemProperties = unsafe {
                        get_one(
                            self.queries.zes_memory_get_properties,
                            handle,
                            Some(ZES_STRUCTURE_TYPE_MEM_PROPERTIES),
                        )
                    }?;
                    // SAFETY: as above.
                    let state: Result<ZesMemState, ZeResult> = unsafe {
                        get_one(self.queries.zes_memory_get_state, handle, Some(ZES_STRUCTURE_TYPE_MEM_STATE))
                    };
                    Ok(MemoryModule {
                        memory_type: properties.memory_type,
                        location: properties.location,
                        subdevice: on_subdevice(properties.on_subdevice, properties.subdevice_id),
                        physical_size: properties.physical_size,
                        bus_width: properties.bus_width,
                        channels: properties.num_channels,
                        state: state.map(|state| MemoryState {
                            health: state.health,
                            free: state.free,
                            size: state.size,
                        }),
                    })
                })
                .collect())
        }

        /// `zesDeviceEnumTemperatureSensors`, the properties and the reading of each.
        pub fn sysman_temperatures(
            &self,
            device: SysmanDevice,
        ) -> Result<Vec<Result<TemperatureSensor, ZeResult>>, ZeResult> {
            // SAFETY: `device` came from zesDeviceGet.
            let handles =
                unsafe { enumerate_with(self.queries.zes_device_enum_temperature_sensors, device.0) }?;
            Ok(handles
                .into_iter()
                .map(|handle| {
                    // SAFETY: the struct is plain data with a leading stype; `handle` came from the
                    // enumeration above.
                    let properties: ZesTempProperties = unsafe {
                        get_one(
                            self.queries.zes_temperature_get_properties,
                            handle,
                            Some(ZES_STRUCTURE_TYPE_TEMP_PROPERTIES),
                        )
                    }?;
                    // SAFETY: `f64` is plain data; `handle` came from the enumeration above.
                    let current = unsafe { get_one(self.queries.zes_temperature_get_state, handle, None) };
                    Ok(TemperatureSensor {
                        sensor: properties.sensor_type,
                        subdevice: on_subdevice(properties.on_subdevice, properties.subdevice_id),
                        max: properties.max_temperature,
                        current,
                    })
                })
                .collect())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "unix_tests.rs"]
mod tests;
