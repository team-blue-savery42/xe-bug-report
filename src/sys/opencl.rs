// SPDX-License-Identifier: MIT
//! A minimal, safe, read-only binding of the OpenCL ICD loader (`OpenCL.dll` on Windows,
//! `libOpenCL.so.1` on Linux), loaded at run time: the platforms, their devices and the
//! properties of each, as `CL/cl.h` (OpenCL 1.2 and later) defines them, and, for the compile
//! check, a context, a program built from source and a kernel. Nothing runs on a device.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};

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
/// `CL_DEVICE_PCI_BUS_INFO_KHR` (`cl_khr_pci_bus_info`): domain, bus, device and function.
pub const DEVICE_PCI_BUS_INFO: u32 = 0x410f;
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
    build: Option<BuildFunctions>,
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
    /// Loads the ICD loader and resolves the four entry points of the listing, and those of the
    /// compile check where it has them all; the error is the system's text.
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
                build: BuildFunctions::resolve(library),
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
        self.devices_of_type(platform, DEVICE_TYPE_ALL)
    }

    /// A string property of a platform (`PLATFORM_*`).
    pub fn platform_text(&self, platform: Platform, param: u32) -> Result<String, ClResult> {
        info_bytes(self.get_platform_info, platform.0, param).map(|bytes| text(&bytes))
    }

    /// A string property of a device.
    pub fn device_text(&self, device: Device, param: u32) -> Result<String, ClResult> {
        info_bytes(self.get_device_info, device.0, param).map(|bytes| text(&bytes))
    }

    /// The raw bytes of a device property.
    pub fn device_bytes(&self, device: Device, param: u32) -> Result<Vec<u8>, ClResult> {
        info_bytes(self.get_device_info, device.0, param)
    }

    /// A number property of a device (`cl_uint`, `cl_ulong` or `cl_bitfield`).
    pub fn device_number(&self, device: Device, param: u32) -> Result<u64, ClResult> {
        info_bytes(self.get_device_info, device.0, param).map(|bytes| number(&bytes))
    }
}

/// `CL_DEVICE_TYPE_GPU`.
pub const DEVICE_TYPE_GPU: u64 = 1 << 2;
/// `CL_PROGRAM_BINARY_SIZES`: one `size_t` per device of the program.
const PROGRAM_BINARY_SIZES: u32 = 0x1165;
/// `CL_PROGRAM_BUILD_LOG`.
const PROGRAM_BUILD_LOG: u32 = 0x1183;

type CreateContext = unsafe extern "system" fn(
    *const isize,
    u32,
    *const Handle,
    *const c_void,
    *mut c_void,
    *mut ClResult,
) -> Handle;
type CreateProgramWithSource =
    unsafe extern "system" fn(Handle, u32, *const *const c_char, *const usize, *mut ClResult) -> Handle;
type BuildProgram = unsafe extern "system" fn(
    Handle,
    u32,
    *const Handle,
    *const c_char,
    *const c_void,
    *mut c_void,
) -> ClResult;
type GetProgramBuildInfo =
    unsafe extern "system" fn(Handle, Handle, u32, usize, *mut c_void, *mut usize) -> ClResult;
type CreateKernel = unsafe extern "system" fn(Handle, *const c_char, *mut ClResult) -> Handle;
type Release = unsafe extern "system" fn(Handle) -> ClResult;

/// The entry points of building a program, resolved together.
struct BuildFunctions {
    create_context: CreateContext,
    release_context: Release,
    create_program_with_source: CreateProgramWithSource,
    build_program: BuildProgram,
    get_program_info: GetInfo,
    get_program_build_info: GetProgramBuildInfo,
    release_program: Release,
    create_kernel: CreateKernel,
    release_kernel: Release,
}

impl BuildFunctions {
    /// Resolves every build entry point, or None when the loader lacks one.
    ///
    /// # Safety
    /// `library` must be a live handle of the ICD loader.
    unsafe fn resolve(library: *mut c_void) -> Option<Self> {
        // SAFETY: forwarded from the caller; each type is the signature `CL/cl.h` declares.
        unsafe {
            Some(Self {
                create_context: symbol(library, c"clCreateContext").ok()?,
                release_context: symbol(library, c"clReleaseContext").ok()?,
                create_program_with_source: symbol(library, c"clCreateProgramWithSource").ok()?,
                build_program: symbol(library, c"clBuildProgram").ok()?,
                get_program_info: symbol(library, c"clGetProgramInfo").ok()?,
                get_program_build_info: symbol(library, c"clGetProgramBuildInfo").ok()?,
                release_program: symbol(library, c"clReleaseProgram").ok()?,
                create_kernel: symbol(library, c"clCreateKernel").ok()?,
                release_kernel: symbol(library, c"clReleaseKernel").ok()?,
            })
        }
    }
}

/// A context of one device; released on drop.
pub struct Context<'a> {
    build: &'a BuildFunctions,
    handle: Handle,
    device: Device,
}

/// A program of a context; released on drop.
pub struct Program<'c> {
    context: &'c Context<'c>,
    handle: Handle,
}

/// A kernel of a program; released on drop.
pub struct Kernel<'p> {
    program: &'p Program<'p>,
    handle: Handle,
}

/// Turns the handle and error code a `clCreate*` call returned into a result.
fn created(handle: Handle, code: ClResult) -> Result<Handle, ClResult> {
    match (code, handle.is_null()) {
        (CL_SUCCESS, false) => Ok(handle),
        (CL_SUCCESS, true) => Err(CL_INVALID_VALUE),
        (code, _) => Err(code),
    }
}

/// `CL_INVALID_VALUE`, for a creation that reported success without a handle.
const CL_INVALID_VALUE: ClResult = -30;

impl OpenCl {
    /// `clGetDeviceIDs` of the devices of `device_type` (`DEVICE_TYPE_*` bits).
    pub fn devices_of_type(&self, platform: Platform, device_type: u64) -> Result<Vec<Device>, ClResult> {
        // SAFETY: `platform` came from clGetPlatformIDs; the pointers are as for `platforms`.
        let handles = enumerate(|count, handles, found| unsafe {
            (self.get_device_ids)(platform.0, device_type, count, handles, found)
        })?;
        Ok(handles.into_iter().map(Device).collect())
    }

    /// `clCreateContext` of `device` alone, without properties or a notification callback.
    pub fn create_context(&self, device: Device) -> Result<Context<'_>, ClResult> {
        let build = self.build.as_ref().ok_or(CL_MISSING_ENTRY_POINT)?;
        let mut code = CL_SUCCESS;
        // SAFETY: `device` came from clGetDeviceIDs and is passed as an array of one; NULL
        // properties and callback are allowed, and `code` is live for the call.
        let handle = unsafe {
            (build.create_context)(
                std::ptr::null(),
                1,
                &raw const device.0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &raw mut code,
            )
        };
        Ok(Context { build, handle: created(handle, code)?, device })
    }
}

impl Context<'_> {
    /// `clCreateProgramWithSource` of `source`.
    pub fn create_program(&self, source: &str) -> Result<Program<'_>, ClResult> {
        let text = source.as_ptr().cast::<c_char>();
        let length = source.len();
        let mut code = CL_SUCCESS;
        // SAFETY: the context is live; one string of `length` bytes (no NUL needed with a length)
        // and `code` are live for the call.
        let handle = unsafe {
            (self.build.create_program_with_source)(
                self.handle,
                1,
                &raw const text,
                &raw const length,
                &raw mut code,
            )
        };
        Ok(Program { context: self, handle: created(handle, code)? })
    }
}

impl Program<'_> {
    /// `clBuildProgram` for the context's device with `options`, synchronously.
    #[must_use]
    pub fn build(&self, options: &CStr) -> ClResult {
        let device = self.context.device.0;
        // SAFETY: the program and device are live; the device array of one, the options and the
        // NULL callback are valid for the call.
        unsafe {
            (self.context.build.build_program)(
                self.handle,
                1,
                &raw const device,
                options.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        }
    }

    /// The build log of the context's device (`CL_PROGRAM_BUILD_LOG`).
    pub fn build_log(&self) -> Result<String, ClResult> {
        let f = self.context.build.get_program_build_info;
        let device = self.context.device.0;
        let mut size = 0usize;
        // SAFETY: the program and device are live; a NULL buffer asks for the size only.
        let result =
            unsafe { f(self.handle, device, PROGRAM_BUILD_LOG, 0, std::ptr::null_mut(), &raw mut size) };
        if result != CL_SUCCESS {
            return Err(result);
        }
        let mut value = vec![0u8; size];
        // SAFETY: `value` holds `size` writable bytes.
        let result = unsafe {
            f(self.handle, device, PROGRAM_BUILD_LOG, size, value.as_mut_ptr().cast(), std::ptr::null_mut())
        };
        if result != CL_SUCCESS {
            return Err(result);
        }
        Ok(text(&value))
    }

    /// The size of the binary built for the context's device (`CL_PROGRAM_BINARY_SIZES`).
    pub fn binary_size(&self) -> Result<u64, ClResult> {
        info_bytes(self.context.build.get_program_info, self.handle, PROGRAM_BINARY_SIZES)
            .map(|bytes| number(&bytes))
    }

    /// `clCreateKernel` of the kernel `name`.
    pub fn create_kernel(&self, name: &CStr) -> Result<Kernel<'_>, ClResult> {
        let mut code = CL_SUCCESS;
        // SAFETY: the program is live; the name and `code` are live for the call.
        let handle = unsafe { (self.context.build.create_kernel)(self.handle, name.as_ptr(), &raw mut code) };
        Ok(Kernel { program: self, handle: created(handle, code)? })
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle came from clCreateContext; its programs borrow it and are gone.
        unsafe { (self.build.release_context)(self.handle) };
    }
}

impl Drop for Program<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle came from clCreateProgramWithSource; its kernels borrow it and are gone.
        unsafe { (self.context.build.release_program)(self.handle) };
    }
}

impl Drop for Kernel<'_> {
    fn drop(&mut self) {
        // SAFETY: the handle came from clCreateKernel and is released once.
        unsafe { (self.program.context.build.release_kernel)(self.handle) };
    }
}
