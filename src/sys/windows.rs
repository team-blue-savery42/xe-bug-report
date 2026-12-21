// SPDX-License-Identifier: MIT
//! Safe wrappers over the few `windows-sys` calls xe-bug-report needs: job objects, token
//! elevation and user, file owners and access lists, the OEM code page and a console Ctrl+C
//! handler. Every `unsafe` block carries a `// SAFETY:` comment.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Globalization::{GetOEMCP, MultiByteToWideChar};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce, GetTokenInformation,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_ELEVATION,
    TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `CREATE_NO_WINDOW` for `CommandExt::creation_flags`.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A job object created with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; closing it kills its processes.
#[derive(Debug)]
pub struct Job {
    handle: isize,
}

impl Job {
    /// Creates the job.
    pub fn create() -> io::Result<Self> {
        // SAFETY: both arguments may be null (default security, unnamed job); the call returns a
        // new handle or null.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Owned from here on: dropped (and closed) on every early return below.
        let job = Self { handle: handle as isize };

        // SAFETY: the struct is plain data for which all-zero bytes is a valid value.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `handle` is a live job handle; `limits` is a valid structure of the class named,
        // and the size passed is its size.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Assigns `child` to the job.
    pub fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: the job handle is live while `self` exists, and the process handle is live while
        // `child` is borrowed.
        let ok = unsafe { AssignProcessToJobObject(self.handle as HANDLE, child.as_raw_handle() as HANDLE) };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }

    /// Terminates every process in the job.
    pub fn terminate(&self) -> io::Result<()> {
        // SAFETY: the job handle is live while `self` exists.
        let ok = unsafe { TerminateJobObject(self.handle as HANDLE, 1) };
        if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: `handle` is owned by this value and closed exactly once; with
        // KILL_ON_JOB_CLOSE this also kills whatever is still in the job.
        unsafe {
            CloseHandle(self.handle as HANDLE);
        }
    }
}

/// Set by [`on_console_ctrl`] while a [`CtrlCGuard`] is installed.
static CTRL_C_SEEN: AtomicBool = AtomicBool::new(false);

/// The console control handler of [`CtrlCGuard`]: Ctrl+C and Ctrl+Break are recorded and do not
/// end the process; every other event goes on to the default handler.
unsafe extern "system" fn on_console_ctrl(kind: u32) -> i32 {
    if kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT {
        CTRL_C_SEEN.store(true, Ordering::SeqCst);
        1
    } else {
        0
    }
}

/// While alive, Ctrl+C and Ctrl+Break no longer end the process.
///
/// [`CtrlCGuard::seen`] says whether one was pressed. For a step that must not be cut off half-way,
/// such as a system-wide trace that would keep recording after the process ended.
#[derive(Debug)]
pub struct CtrlCGuard {
    installed: bool,
}

impl CtrlCGuard {
    /// Installs the handler; without a console it does nothing and [`seen`](Self::seen) stays false.
    #[must_use]
    pub fn install() -> Self {
        CTRL_C_SEEN.store(false, Ordering::SeqCst);
        // SAFETY: the handler is a plain `extern "system"` function that only stores an atomic.
        let installed = unsafe { SetConsoleCtrlHandler(Some(on_console_ctrl), 1) } != 0;
        Self { installed }
    }

    /// Whether Ctrl+C or Ctrl+Break was pressed since [`install`](Self::install).
    #[must_use]
    pub fn seen(&self) -> bool {
        CTRL_C_SEEN.load(Ordering::SeqCst)
    }
}

impl Drop for CtrlCGuard {
    fn drop(&mut self) {
        if self.installed {
            // SAFETY: removes the handler added by `install`; the function stays valid.
            unsafe {
                SetConsoleCtrlHandler(Some(on_console_ctrl), 0);
            }
        }
    }
}

/// Ends the process at once with `code`: `TerminateProcess` on itself, which runs no DLL detach
/// handlers. For the Level Zero children, whose loaded driver may hang in its own exit handlers on a
/// wedged GPU after the result is written.
pub fn exit_immediately(code: i32) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    // SAFETY: the pseudo handle of the current process needs no closing; TerminateProcess on it does
    // not return when it succeeds. The exit code is the bit pattern of `code`.
    unsafe { TerminateProcess(GetCurrentProcess(), code.cast_unsigned()) };
    // Only reached if terminating failed.
    std::process::abort()
}

/// The process token, opened for queries; None when it cannot be opened.
fn process_token() -> Option<HANDLE> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing; `token` is a valid
    // out pointer.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    (opened != 0).then_some(token)
}

/// Whether the process token is elevated (`TokenElevation`).
pub fn is_elevated() -> bool {
    let Some(token) = process_token() else {
        return false;
    };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned = 0u32;
    // SAFETY: `token` is a live token handle with TOKEN_QUERY access; `elevation` is a valid
    // buffer of the size passed; `returned` is a valid out pointer.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&raw mut elevation).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    // SAFETY: `token` was opened above and is closed exactly once.
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevation.TokenIsElevated != 0
}

/// The SID of the user the process runs as (`TokenUser`), as a string such as `S-1-5-21-...`.
/// An elevated process has the same user as the prompt it was started from.
#[must_use]
pub fn current_user_sid() -> Option<String> {
    let token = process_token()?;
    let mut needed = 0u32;
    // SAFETY: `token` is a live token handle with TOKEN_QUERY access; a null buffer of size 0 asks
    // for the required size, written to `needed`.
    unsafe {
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut needed);
    }
    // u64 elements keep the buffer aligned for TOKEN_USER and the SID it points into.
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    let size = u32::try_from(buffer.len() * 8).unwrap_or(0);
    // SAFETY: `buffer` holds `size` writable bytes, aligned for TOKEN_USER; `needed` is a valid
    // out pointer.
    let ok =
        unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), size, &raw mut needed) };
    // SAFETY: `token` was opened by process_token and is closed exactly once.
    unsafe {
        CloseHandle(token);
    }
    if ok == 0 {
        return None;
    }
    // SAFETY: the call succeeded, so `buffer` starts with a TOKEN_USER whose SID points into it.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    sid_string(sid)
}

/// The string form of `sid` (`ConvertSidToStringSidW`); None when it cannot be converted.
fn sid_string(sid: PSID) -> Option<String> {
    if sid.is_null() {
        return None;
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` points to a valid SID owned by the caller; `text` is a valid out pointer.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return None;
    }
    // A SID string is short; the bound only guards against a missing terminator.
    let mut len = 0;
    // SAFETY: on success `text` is a NUL-terminated UTF-16 string allocated with LocalAlloc, so
    // every unit up to the terminator is readable.
    while len < SID_STRING_MAX && unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `text` is valid for `len` units, counted above.
    let result = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: `text` was allocated by ConvertSidToStringSidW and is freed exactly once.
    unsafe {
        LocalFree(text.cast());
    }
    Some(result)
}

/// Longest SID string read (a SID has at most 15 sub-authorities of 10 digits each).
const SID_STRING_MAX: usize = 256;

/// One entry of an access list: the trustee's SID string, the ACE type and flags, and the access
/// mask. Entries of a type other than access allowed or denied (and their callback forms) have an
/// empty SID and mask 0.
pub type AceEntry = (String, u8, u8, u32);

/// `ACCESS_ALLOWED_ACE_TYPE`, `ACCESS_DENIED_ACE_TYPE` and their callback forms, which share the
/// layout of `ACCESS_ALLOWED_ACE`.
const SIMPLE_ACE_TYPES: [u8; 4] = [0, 1, 9, 10];

/// The owner SID and the access list (DACL) of the file `path`. The list is None when the file has
/// no DACL, which gives everyone full access.
///
/// # Errors
///
/// The OS error when the security information cannot be read, or an error when the owner cannot
/// be converted to a string.
pub fn file_owner_and_dacl(path: &Path) -> io::Result<(String, Option<Vec<AceEntry>>)> {
    let wide = wide_nul(path)?;
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated; the out pointers are valid; owner and DACL point into the
    // descriptor, which is freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    let owner = sid_string(owner);
    let entries = (!dacl.is_null()).then(|| dacl_entries(dacl));
    // SAFETY: `descriptor` was allocated by GetNamedSecurityInfoW and is freed exactly once; owner
    // and DACL are not used after this.
    unsafe {
        LocalFree(descriptor);
    }
    let owner = owner.ok_or_else(|| io::Error::other("the owner cannot be read"))?;
    Ok((owner, entries))
}

/// The entries of the access list `dacl`.
fn dacl_entries(dacl: *mut ACL) -> Vec<AceEntry> {
    // SAFETY: `dacl` is a valid ACL returned by GetNamedSecurityInfoW.
    let count = unsafe { (*dacl).AceCount };
    let mut out = Vec::with_capacity(usize::from(count));
    for index in 0..u32::from(count) {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `index` is below the ACL's entry count; `ace` is a valid out pointer.
        if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 || ace.is_null() {
            continue;
        }
        // SAFETY: every ACE starts with an ACE_HEADER.
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        if !SIMPLE_ACE_TYPES.contains(&header.AceType) {
            out.push((String::new(), header.AceType, header.AceFlags, 0));
            continue;
        }
        let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: these types have the ACCESS_ALLOWED_ACE layout; the SID starts at `SidStart`.
        let (mask, sid) = unsafe { ((*ace).Mask, (&raw mut (*ace).SidStart).cast::<core::ffi::c_void>()) };
        out.push((sid_string(sid).unwrap_or_default(), header.AceType, header.AceFlags, mask));
    }
    out
}

/// The system directory (`GetSystemDirectoryW`, normally `C:\Windows\System32`); None when it
/// cannot be read.
#[must_use]
pub fn system_directory() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 260];
    // Two tries: the first call reports the size needed when the buffer is too small.
    for _ in 0..2 {
        let size = u32::try_from(buffer.len()).ok()?;
        // SAFETY: `buffer` holds `size` writable UTF-16 units.
        let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), size) } as usize;
        if written == 0 {
            return None;
        }
        if written < buffer.len() {
            buffer.truncate(written);
            return Some(PathBuf::from(OsString::from_wide(&buffer)));
        }
        buffer.resize(written, 0);
    }
    None
}

/// `path` as a NUL-terminated UTF-16 string; `InvalidInput` when it holds a NUL.
fn wide_nul(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    wide.push(0);
    Ok(wide)
}

/// Decodes `bytes` from the OEM code page (`GetOEMCP` + `MultiByteToWideChar`) into UTF-8;
/// lossy when that fails.
pub fn oem_to_utf8(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    // SAFETY: GetOEMCP takes no arguments and touches no memory.
    let code_page = unsafe { GetOEMCP() };
    // SAFETY: `bytes` is valid for `len` bytes; a null output buffer with size 0 asks for the
    // required length.
    let needed = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `bytes` is valid for `len` bytes and `wide` for `needed` UTF-16 units, the size
    // passed.
    let written =
        unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), needed) };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    wide.truncate(written as usize);
    String::from_utf16_lossy(&wide)
}

/// Protected DACL: owner, Administrators and SYSTEM get full control, inherited by children;
/// nothing is inherited from the parent directory.
const PRIVATE_DIR_SDDL: &str = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)";

/// Creates the directory `path` (its parent must exist) with a protected DACL that grants access
/// to the owner, Administrators and SYSTEM only, whatever the parent's ACL allows. Fails closed: if
/// the descriptor cannot be built the directory is not created. An existing `path` is an
/// `AlreadyExists` error.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let wide_path = wide_nul(path)?;
    let sddl: Vec<u16> = PRIVATE_DIR_SDDL.encode_utf16().chain(std::iter::once(0)).collect();

    let mut descriptor: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `sddl` is a NUL-terminated UTF-16 string; `descriptor` is a valid out pointer and the
    // size out parameter may be null.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `wide_path` is NUL-terminated; `attributes` and the descriptor it points to are valid
    // for the duration of the call.
    let created = unsafe { CreateDirectoryW(wide_path.as_ptr(), &attributes) };
    let result = if created == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    // SAFETY: `descriptor` was allocated by the conversion above with LocalAlloc and is freed
    // exactly once, on success and failure alike.
    unsafe {
        LocalFree(descriptor);
    }
    result
}
