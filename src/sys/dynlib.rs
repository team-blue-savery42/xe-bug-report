// SPDX-License-Identifier: MIT
//! Opening a shared library at run time and resolving its symbols: `dlopen` on Linux,
//! `LoadLibraryExW` on Windows. A library is never closed: GPU drivers start threads that may
//! outlive any point at which closing it would be safe.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_void};

/// Opens library `name` by the dynamic loader's search; the error is the system's text.
#[cfg(unix)]
pub fn open(name: &str) -> Result<*mut c_void, String> {
    let name = std::ffi::CString::new(name).map_err(|error| error.to_string())?;
    // SAFETY: `name` is NUL-terminated; dlopen runs the library's initialisers, which is what
    // loading it means.
    let library = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if library.is_null() { Err(last_error()) } else { Ok(library) }
}

/// Opens library `name` from the application directory, System32 and the directories added for
/// the process (`LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`), never from the current directory or PATH;
/// the error is the system's text.
#[cfg(windows)]
pub fn open(name: &str) -> Result<*mut c_void, String> {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LoadLibraryExW};
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `name` is NUL-terminated UTF-16 and no file handle is passed. Loading runs the
    // library's initialisers, which is what loading it means.
    let library =
        unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) };
    if library.is_null() { Err(std::io::Error::last_os_error().to_string()) } else { Ok(library) }
}

/// The text of the last `dlopen`/`dlsym` error.
#[cfg(unix)]
fn last_error() -> String {
    // SAFETY: dlerror returns NULL or a pointer to a NUL-terminated string that stays valid
    // until the next dl* call on this thread; it is copied before any such call.
    let text = unsafe { libc::dlerror() };
    if text.is_null() {
        return "unknown error".to_owned();
    }
    // SAFETY: `text` is non-null and NUL-terminated (see above).
    unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned()
}

/// The address of `name` in `library`, or the error text.
///
/// # Safety
/// `library` must be a live handle from [`open`].
pub unsafe fn address(library: *mut c_void, name: &CStr) -> Result<*mut c_void, String> {
    #[cfg(unix)]
    // SAFETY: `library` is live (caller) and `name` is NUL-terminated.
    let address = unsafe { libc::dlsym(library, name.as_ptr()) };
    #[cfg(windows)]
    // SAFETY: `library` is live (caller) and `name` is NUL-terminated ANSI text.
    let address =
        unsafe { windows_sys::Win32::System::LibraryLoader::GetProcAddress(library, name.as_ptr().cast()) }
            .map_or(std::ptr::null_mut(), |f| f as *mut c_void);
    if !address.is_null() {
        return Ok(address);
    }
    #[cfg(unix)]
    let error = last_error();
    #[cfg(windows)]
    let error = std::io::Error::last_os_error().to_string();
    Err(format!("{}: {error}", name.to_string_lossy()))
}

/// The file the library holding `address` was loaded from, when the system says.
///
/// # Safety
/// `address` must lie in a library that stays loaded.
#[cfg(unix)]
pub unsafe fn file(_library: *mut c_void, address: *mut c_void) -> Option<String> {
    // SAFETY: Dl_info is plain data for which all-zero bytes is valid.
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is writable; dladdr only looks the address up.
    if unsafe { libc::dladdr(address, &raw mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: dli_fname is a NUL-terminated string the dynamic loader keeps while the library
    // stays loaded, which it does for the life of the process.
    Some(unsafe { CStr::from_ptr(info.dli_fname) }.to_string_lossy().into_owned())
}

/// The file the library was loaded from, when the system says.
///
/// # Safety
/// `library` must be a live handle from [`open`].
#[cfg(windows)]
pub unsafe fn file(library: *mut c_void, _address: *mut c_void) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut buffer = vec![0u16; 32_768];
    let size = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
    // SAFETY: `library` is live (caller) and `buffer` holds `size` writable UTF-16 units.
    let written = unsafe { GetModuleFileNameW(library, buffer.as_mut_ptr(), size) } as usize;
    (written > 0 && written < buffer.len()).then(|| String::from_utf16_lossy(&buffer[..written]))
}
