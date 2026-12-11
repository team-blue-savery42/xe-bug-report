// SPDX-License-Identifier: MIT
//! A minimal, safe, read-only binding of the OpenCL ICD loader (`OpenCL.dll` on Windows,
//! `libOpenCL.so.1` on Linux), loaded at run time: the platforms, their devices and the
//! properties of each, as `CL/cl.h` (OpenCL 1.2 and later) defines them. Nothing is created on a
//! device.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_void};

use super::dynlib;

/// `cl_int`: an OpenCL result code.
pub type ClResult = i32;
/// `CL_SUCCESS`.
pub const CL_SUCCESS: ClResult = 0;
/// Returned by a wrapper whose entry point the loader does not export; not an OpenCL code.
pub const CL_MISSING_ENTRY_POINT: ClResult = i32::MIN;

/// The loader's file name.
#[cfg(unix)]
pub const LOADER: &str = "libOpenCL.so.1";
/// The loader's file name.
#[cfg(windows)]
pub const LOADER: &str = "OpenCL.dll";

/// `CL_PLATFORM_*` string queries.
pub const PLATFORM_PROFILE: u32 = 0x0900;
pub const PLATFORM_VERSION: u32 = 0x0901;
pub const PLATFORM_NAME: u32 = 0x0902;
pub const PLATFORM_VENDOR: u32 = 0x0903;
/// `CL_DEVICE_*` queries: the type (a `cl_bitfield`), numbers and strings.
pub const DEVICE_TYPE: u32 = 0x1000;
pub const DEVICE_VENDOR_ID: u32 = 0x1001;
pub const DEVICE_MAX_COMPUTE_UNITS: u32 = 0x1002;
pub const DEVICE_MAX_CLOCK_FREQUENCY: u32 = 0x100c;
pub const DEVICE_MAX_MEM_ALLOC_SIZE: u32 = 0x1010;
pub const DEVICE_GLOBAL_MEM_SIZE: u32 = 0x101f;
pub const DEVICE_NAME: u32 = 0x102b;
pub const DEVICE_VENDOR: u32 = 0x102c;
pub const DRIVER_VERSION: u32 = 0x102d;
pub const DEVICE_VERSION: u32 = 0x102f;
pub const DEVICE_OPENCL_C_VERSION: u32 = 0x103d;
/// `CL_DEVICE_TYPE_ALL`.
const DEVICE_TYPE_ALL: u64 = 0xffff_ffff;

type Handle = *mut c_void;
type GetPlatformIds = unsafe extern "system" fn(u32, *mut Handle, *mut u32) -> ClResult;
type GetInfo = unsafe extern "system" fn(Handle, u32, usize, *mut c_void, *mut usize) -> ClResult;
type GetDeviceIds = unsafe extern "system" fn(Handle, u64, u32, *mut Handle, *mut u32) -> ClResult;

/// A platform handle.
#[derive(Debug, Clone, Copy)]
pub struct Platform(Handle);
/// A device handle.
#[derive(Debug, Clone, Copy)]
pub struct Device(Handle);

/// The loaded ICD loader.
pub struct OpenCl {
    get_platform_ids: GetPlatformIds,
    get_platform_info: GetInfo,
    get_device_ids: GetDeviceIds,
    get_device_info: GetInfo,
    file: Option<String>,
}

/// Resolves `name` in `library` as a function of type `F`.
///
/// # Safety
/// `library` must be a live handle and `F` the function type of the symbol's real signature.
unsafe fn symbol<F: Copy>(library: *mut c_void, name: &CStr) -> Result<F, String> {
    // SAFETY: forwarded from the caller.
    let address = unsafe { dynlib::address(library, name) }?;
    // SAFETY: a function pointer has the size of a data pointer on the platforms served, and the
    // caller guarantees `F` is the symbol's signature.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address) })
}

/// Calls `f(count, NULL, &n)` then `f(n, buffer, NULL)`, the OpenCL enumeration pattern.
fn enumerate(f: impl Fn(u32, *mut Handle, *mut u32) -> ClResult) -> Result<Vec<Handle>, ClResult> {
    let mut count = 0u32;
    let result = f(0, std::ptr::null_mut(), &raw mut count);
    if result != CL_SUCCESS {
        return Err(result);
    }
    let mut handles = vec![std::ptr::null_mut(); count as usize];
    let result = f(count, handles.as_mut_ptr(), std::ptr::null_mut());
    if result != CL_SUCCESS {
        return Err(result);
    }
    Ok(handles)
}

/// Asks `f(handle, param, size, buffer, &size)` for the size, then the value, as bytes.
fn info_bytes(f: GetInfo, handle: Handle, param: u32) -> Result<Vec<u8>, ClResult> {
    let mut size = 0usize;
    // SAFETY: `handle` is live (callers pass handles from the enumeration); a NULL buffer asks for
    // the size only.
    let result = unsafe { f(handle, param, 0, std::ptr::null_mut(), &raw mut size) };
    if result != CL_SUCCESS {
        return Err(result);
    }
    let mut value = vec![0u8; size];
    // SAFETY: `value` holds `size` writable bytes.
    let result = unsafe { f(handle, param, size, value.as_mut_ptr().cast(), std::ptr::null_mut()) };
    if result != CL_SUCCESS {
        return Err(result);
    }
    Ok(value)
}

/// A string value: the bytes up to the first NUL.
fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

/// A number value of up to 8 bytes, little-endian as the host stores it.
fn number(bytes: &[u8]) -> u64 {
    let mut value = [0u8; 8];
    let n = bytes.len().min(8);
    value[..n].copy_from_slice(&bytes[..n]);
    u64::from_le_bytes(value)
}

impl OpenCl {
    /// Loads the ICD loader and resolves the four entry points; the error is the system's text.
    pub fn load() -> Result<Self, String> {
        let library = dynlib::open(LOADER)?;
        // SAFETY: `library` is the live handle opened above, and each type is the signature
        // `CL/cl.h` declares for that symbol.
        let opencl = unsafe {
            let get_platform_ids: GetPlatformIds = symbol(library, c"clGetPlatformIDs")?;
            Self {
                get_platform_ids,
                get_platform_info: symbol(library, c"clGetPlatformInfo")?,
                get_device_ids: symbol(library, c"clGetDeviceIDs")?,
                get_device_info: symbol(library, c"clGetDeviceInfo")?,
                file: dynlib::file(library, get_platform_ids as *mut c_void),
            }
        };
        Ok(opencl)
    }

    /// The file the loader was loaded from, when the system says.
    #[must_use]
    pub fn file(&self) -> Option<&str> {
        self.file.as_deref()
    }

    /// `clGetPlatformIDs`.
    pub fn platforms(&self) -> Result<Vec<Platform>, ClResult> {
        // SAFETY: the pointers are as `enumerate` passes them: NULL or `count` writable slots.
        let handles =
            enumerate(|count, handles, found| unsafe { (self.get_platform_ids)(count, handles, found) })?;
        Ok(handles.into_iter().map(Platform).collect())
    }

    /// `clGetDeviceIDs` of every device type.
    pub fn devices(&self, platform: Platform) -> Result<Vec<Device>, ClResult> {
        // SAFETY: `platform` came from clGetPlatformIDs; the pointers are as for `platforms`.
        let handles = enumerate(|count, handles, found| unsafe {
            (self.get_device_ids)(platform.0, DEVICE_TYPE_ALL, count, handles, found)
        })?;
        Ok(handles.into_iter().map(Device).collect())
    }

    /// A string property of a platform (`PLATFORM_*`).
    pub fn platform_text(&self, platform: Platform, param: u32) -> Result<String, ClResult> {
        info_bytes(self.get_platform_info, platform.0, param).map(|bytes| text(&bytes))
    }

    /// A string property of a device.
    pub fn device_text(&self, device: Device, param: u32) -> Result<String, ClResult> {
        info_bytes(self.get_device_info, device.0, param).map(|bytes| text(&bytes))
    }

    /// A number property of a device (`cl_uint`, `cl_ulong` or `cl_bitfield`).
    pub fn device_number(&self, device: Device, param: u32) -> Result<u64, ClResult> {
        info_bytes(self.get_device_info, device.0, param).map(|bytes| number(&bytes))
    }
}
