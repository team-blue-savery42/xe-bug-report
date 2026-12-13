// SPDX-License-Identifier: MIT
//! The Level Zero module entry points (`ze_api.h`): building a SPIR-V module for a device, which
//! runs the graphics compiler, its build log and native binary, and creating a kernel from it.
//! Nothing is submitted to the device.
//!
//! The module, its build log and the kernel are released on drop, the kernel before its module
//! and the module before the context it borrows. Every entry point is optional: a loader that
//! lacks one makes its wrapper return [`ZE_RESULT_MISSING_ENTRY_POINT`].

use std::ffi::{CStr, c_char, c_void};

use super::{Context, Device, Handle, ZE_RESULT_MISSING_ENTRY_POINT, ZeResult, succeeded, symbol};

const ZE_STRUCTURE_TYPE_MODULE_DESC: u32 = 0x1b;
const ZE_STRUCTURE_TYPE_KERNEL_DESC: u32 = 0x1d;
/// `ZE_MODULE_FORMAT_IL_SPIRV`.
const ZE_MODULE_FORMAT_IL_SPIRV: u32 = 0;

/// `ze_module_desc_t`.
#[repr(C)]
struct ZeModuleDesc {
    stype: u32,
    p_next: *const c_void,
    format: u32,
    input_size: usize,
    p_input_module: *const u8,
    p_build_flags: *const c_char,
    p_constants: *const c_void,
}

/// `ze_kernel_desc_t`.
#[repr(C)]
struct ZeKernelDesc {
    stype: u32,
    p_next: *const c_void,
    flags: u32,
    p_kernel_name: *const c_char,
}

const _: () = assert!(std::mem::size_of::<ZeModuleDesc>() == 56);
const _: () = assert!(std::mem::offset_of!(ZeModuleDesc, input_size) == 24);
const _: () = assert!(std::mem::offset_of!(ZeModuleDesc, p_constants) == 48);
const _: () = assert!(std::mem::size_of::<ZeKernelDesc>() == 32);
const _: () = assert!(std::mem::offset_of!(ZeKernelDesc, p_kernel_name) == 24);

type ZeModuleCreate =
    unsafe extern "C" fn(Handle, Handle, *const ZeModuleDesc, *mut Handle, *mut Handle) -> ZeResult;
type ZeGetBytes<T> = unsafe extern "C" fn(Handle, *mut usize, *mut T) -> ZeResult;
type ZeKernelCreate = unsafe extern "C" fn(Handle, *const ZeKernelDesc, *mut Handle) -> ZeResult;
type ZeOneHandle = unsafe extern "C" fn(Handle) -> ZeResult;

/// The module entry points, each optional.
pub(super) struct ModuleFunctions {
    create: Option<ZeModuleCreate>,
    destroy: Option<ZeOneHandle>,
    build_log_get_string: Option<ZeGetBytes<c_char>>,
    build_log_destroy: Option<ZeOneHandle>,
    get_native_binary: Option<ZeGetBytes<u8>>,
    kernel_create: Option<ZeKernelCreate>,
    kernel_destroy: Option<ZeOneHandle>,
}

impl ModuleFunctions {
    /// Resolves every module entry point that `library` exports.
    ///
    /// # Safety
    /// `library` must be a live handle of the Level Zero loader, whose symbols have the signatures
    /// the field types give.
    pub(super) unsafe fn resolve(library: *mut c_void) -> Self {
        // SAFETY: forwarded from the caller for every symbol.
        unsafe {
            Self {
                create: symbol(library, c"zeModuleCreate").ok(),
                destroy: symbol(library, c"zeModuleDestroy").ok(),
                build_log_get_string: symbol(library, c"zeModuleBuildLogGetString").ok(),
                build_log_destroy: symbol(library, c"zeModuleBuildLogDestroy").ok(),
                get_native_binary: symbol(library, c"zeModuleGetNativeBinary").ok(),
                kernel_create: symbol(library, c"zeKernelCreate").ok(),
                kernel_destroy: symbol(library, c"zeKernelDestroy").ok(),
            }
        }
    }
}

/// A built module; destroyed on drop.
pub struct Module<'c> {
    context: &'c Context<'c>,
    handle: Handle,
}

/// A kernel of a module; destroyed on drop.
pub struct Kernel<'m> {
    module: &'m Module<'m>,
    handle: Handle,
}

/// What building a module gave: the module or the result of `zeModuleCreate`, and the build log
/// or the result of reading it (None when the runtime gave no log handle).
pub struct ModuleBuild<'c> {
    pub module: Result<Module<'c>, ZeResult>,
    pub log: Option<Result<String, ZeResult>>,
}

/// Calls `f(handle, &size, NULL)` then `f(handle, &size, buffer)`.
///
/// # Safety
/// `handle` must be live for `f`, and `f` must write at most `size` elements.
unsafe fn get_bytes<T: Copy + Default>(f: Option<ZeGetBytes<T>>, handle: Handle) -> Result<Vec<T>, ZeResult> {
    let f = f.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
    let mut size = 0usize;
    // SAFETY: a NULL buffer asks for the size only.
    succeeded(unsafe { f(handle, &raw mut size, std::ptr::null_mut()) })?;
    let mut data = vec![T::default(); size];
    // SAFETY: `data` holds `size` writable elements.
    succeeded(unsafe { f(handle, &raw mut size, data.as_mut_ptr()) })?;
    data.truncate(size);
    Ok(data)
}

impl Context<'_> {
    /// `zeModuleCreate` of the SPIR-V module `spirv` for `device` with `build_flags`, and the build
    /// log it returned, read and released.
    #[must_use]
    pub fn build_module(&self, device: Device, spirv: &[u8], build_flags: &CStr) -> ModuleBuild<'_> {
        let Some(create) = self.ze.modules.create else {
            return ModuleBuild { module: Err(ZE_RESULT_MISSING_ENTRY_POINT), log: None };
        };
        let desc = ZeModuleDesc {
            stype: ZE_STRUCTURE_TYPE_MODULE_DESC,
            p_next: std::ptr::null(),
            format: ZE_MODULE_FORMAT_IL_SPIRV,
            input_size: spirv.len(),
            p_input_module: spirv.as_ptr(),
            p_build_flags: build_flags.as_ptr(),
            p_constants: std::ptr::null(),
        };
        let mut handle: Handle = std::ptr::null_mut();
        let mut log: Handle = std::ptr::null_mut();
        // SAFETY: the context and device are live; `desc`, the module bytes and the flags it points
        // to, `handle` and `log` are live for the call.
        let result = unsafe { create(self.handle, device.0, &raw const desc, &raw mut handle, &raw mut log) };
        let log = (!log.is_null()).then(|| self.take_build_log(log));
        let module = succeeded(result).map(|()| Module { context: self, handle });
        ModuleBuild { module, log }
    }

    /// The text of build log `log`, which is then destroyed.
    fn take_build_log(&self, log: Handle) -> Result<String, ZeResult> {
        // SAFETY: `log` came from zeModuleCreate and is live until destroyed below.
        let text = unsafe { get_bytes(self.ze.modules.build_log_get_string, log) }.map(|chars| {
            let bytes: Vec<u8> =
                chars.into_iter().take_while(|&c| c != 0).map(|c| c.to_ne_bytes()[0]).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        });
        if let Some(destroy) = self.ze.modules.build_log_destroy {
            // SAFETY: the handle came from zeModuleCreate and is destroyed once.
            unsafe { destroy(log) };
        }
        text
    }
}

impl Module<'_> {
    /// The size of the module's native binary (`zeModuleGetNativeBinary`), the code the compiler
    /// produced for the device.
    pub fn native_binary_size(&self) -> Result<usize, ZeResult> {
        let f = self.context.ze.modules.get_native_binary.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let mut size = 0usize;
        // SAFETY: the module is live; a NULL buffer asks for the size only.
        succeeded(unsafe { f(self.handle, &raw mut size, std::ptr::null_mut()) })?;
        Ok(size)
    }

    /// `zeKernelCreate` of the kernel `name`.
    pub fn create_kernel(&self, name: &CStr) -> Result<Kernel<'_>, ZeResult> {
        let create = self.context.ze.modules.kernel_create.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let desc = ZeKernelDesc {
            stype: ZE_STRUCTURE_TYPE_KERNEL_DESC,
            p_next: std::ptr::null(),
            flags: 0,
            p_kernel_name: name.as_ptr(),
        };
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: the module is live; `desc`, the name and `handle` are live for the call.
        succeeded(unsafe { create(self.handle, &raw const desc, &raw mut handle) })?;
        Ok(Kernel { module: self, handle })
    }
}

impl Drop for Module<'_> {
    fn drop(&mut self) {
        if let Some(destroy) = self.context.ze.modules.destroy {
            // SAFETY: the handle came from zeModuleCreate; its kernels borrow it and are gone.
            unsafe { destroy(self.handle) };
        }
    }
}

impl Drop for Kernel<'_> {
    fn drop(&mut self) {
        if let Some(destroy) = self.module.context.ze.modules.kernel_destroy {
            // SAFETY: the handle came from zeKernelCreate and is destroyed once.
            unsafe { destroy(self.handle) };
        }
    }
}
