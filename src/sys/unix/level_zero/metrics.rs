// SPDX-License-Identifier: MIT
//! The Level Zero metrics entry points (`zet_api.h`): metric groups, activation, the time-based
//! metric streamer and the event-based query pool. They work only in a process started with
//! `ZET_ENABLE_METRICS=1`; without it the driver reports no metric groups.
//!
//! The streamer and the query pool are released on drop, before the context they borrow. Every
//! entry point is optional: an older loader that lacks one makes its wrapper return
//! [`ZE_RESULT_MISSING_ENTRY_POINT`].

use std::ffi::{c_char, c_void};

use super::{
    Context, Device, Handle, LevelZero, ZE_RESULT_MISSING_ENTRY_POINT, ZeEnumerate, ZeResult, c_text,
    enumerate_with, get_one, succeeded, symbol,
};

/// `ZET_METRIC_GROUP_SAMPLING_TYPE_FLAG_EVENT_BASED`: read through a query pool around commands.
pub const SAMPLING_EVENT_BASED: u32 = 1 << 0;
/// `ZET_METRIC_GROUP_SAMPLING_TYPE_FLAG_TIME_BASED`: read through a streamer at a fixed period.
pub const SAMPLING_TIME_BASED: u32 = 1 << 1;

const ZET_STRUCTURE_TYPE_METRIC_GROUP_PROPERTIES: u32 = 0x1;
const ZET_STRUCTURE_TYPE_METRIC_STREAMER_DESC: u32 = 0x3;
const ZET_STRUCTURE_TYPE_METRIC_QUERY_POOL_DESC: u32 = 0x4;
/// `ZET_METRIC_QUERY_POOL_TYPE_PERFORMANCE`.
const ZET_METRIC_QUERY_POOL_TYPE_PERFORMANCE: u32 = 0;
const ZET_MAX_METRIC_GROUP_NAME: usize = 256;
const ZET_MAX_METRIC_GROUP_DESCRIPTION: usize = 256;

/// `zet_metric_group_properties_t`.
#[repr(C)]
struct ZetMetricGroupProperties {
    stype: u32,
    p_next: *mut c_void,
    name: [c_char; ZET_MAX_METRIC_GROUP_NAME],
    description: [c_char; ZET_MAX_METRIC_GROUP_DESCRIPTION],
    sampling_type: u32,
    domain: u32,
    metric_count: u32,
}

/// `zet_metric_streamer_desc_t`.
#[repr(C)]
struct ZetMetricStreamerDesc {
    stype: u32,
    p_next: *const c_void,
    notify_every_n_reports: u32,
    sampling_period: u32,
}

/// `zet_metric_query_pool_desc_t`.
#[repr(C)]
struct ZetMetricQueryPoolDesc {
    stype: u32,
    p_next: *const c_void,
    pool_type: u32,
    count: u32,
}

const _: () = assert!(std::mem::size_of::<ZetMetricGroupProperties>() == 544);
const _: () = assert!(std::mem::offset_of!(ZetMetricGroupProperties, name) == 16);
const _: () = assert!(std::mem::offset_of!(ZetMetricGroupProperties, sampling_type) == 528);
const _: () = assert!(std::mem::offset_of!(ZetMetricGroupProperties, metric_count) == 536);
const _: () = assert!(std::mem::size_of::<ZetMetricStreamerDesc>() == 24);
const _: () = assert!(std::mem::size_of::<ZetMetricQueryPoolDesc>() == 24);

type ZetMetricGroupGetProperties = unsafe extern "C" fn(Handle, *mut ZetMetricGroupProperties) -> ZeResult;
type ZetContextActivateMetricGroups = unsafe extern "C" fn(Handle, Handle, u32, *mut Handle) -> ZeResult;
type ZetMetricStreamerOpen =
    unsafe extern "C" fn(Handle, Handle, Handle, *mut ZetMetricStreamerDesc, Handle, *mut Handle) -> ZeResult;
type ZetMetricStreamerReadData = unsafe extern "C" fn(Handle, u32, *mut usize, *mut u8) -> ZeResult;
type ZetMetricQueryPoolCreate =
    unsafe extern "C" fn(Handle, Handle, Handle, *const ZetMetricQueryPoolDesc, *mut Handle) -> ZeResult;
type ZetMetricQueryCreate = unsafe extern "C" fn(Handle, u32, *mut Handle) -> ZeResult;
type ZetOneHandle = unsafe extern "C" fn(Handle) -> ZeResult;

/// The metrics entry points, each optional.
pub(super) struct MetricFunctions {
    group_get: Option<ZeEnumerate>,
    group_get_properties: Option<ZetMetricGroupGetProperties>,
    activate: Option<ZetContextActivateMetricGroups>,
    streamer_open: Option<ZetMetricStreamerOpen>,
    streamer_read_data: Option<ZetMetricStreamerReadData>,
    streamer_close: Option<ZetOneHandle>,
    query_pool_create: Option<ZetMetricQueryPoolCreate>,
    query_pool_destroy: Option<ZetOneHandle>,
    query_create: Option<ZetMetricQueryCreate>,
    query_destroy: Option<ZetOneHandle>,
}

impl MetricFunctions {
    /// Resolves every metrics entry point that `library` exports.
    ///
    /// # Safety
    /// `library` must be a live handle of the Level Zero loader, whose symbols have the signatures
    /// the field types give.
    pub(super) unsafe fn resolve(library: *mut c_void) -> Self {
        // SAFETY: forwarded from the caller for every symbol.
        unsafe {
            Self {
                group_get: symbol(library, c"zetMetricGroupGet").ok(),
                group_get_properties: symbol(library, c"zetMetricGroupGetProperties").ok(),
                activate: symbol(library, c"zetContextActivateMetricGroups").ok(),
                streamer_open: symbol(library, c"zetMetricStreamerOpen").ok(),
                streamer_read_data: symbol(library, c"zetMetricStreamerReadData").ok(),
                streamer_close: symbol(library, c"zetMetricStreamerClose").ok(),
                query_pool_create: symbol(library, c"zetMetricQueryPoolCreate").ok(),
                query_pool_destroy: symbol(library, c"zetMetricQueryPoolDestroy").ok(),
                query_create: symbol(library, c"zetMetricQueryCreate").ok(),
                query_destroy: symbol(library, c"zetMetricQueryDestroy").ok(),
            }
        }
    }
}

/// A metric group of a device and its properties.
#[derive(Debug, Clone)]
pub struct MetricGroup {
    handle: Handle,
    pub name: String,
    pub description: String,
    /// `SAMPLING_*` bits.
    pub sampling: u32,
    /// The hardware domain; groups of one domain cannot be active together.
    pub domain: u32,
    pub metric_count: u32,
}

/// An open metric streamer; closed on drop.
pub struct MetricStreamer<'c> {
    context: &'c Context<'c>,
    handle: Handle,
}

/// A metric query pool; destroyed on drop.
pub struct MetricQueryPool<'c> {
    context: &'c Context<'c>,
    handle: Handle,
}

/// A metric query; destroyed on drop.
pub struct MetricQuery<'p> {
    pool: &'p MetricQueryPool<'p>,
    handle: Handle,
}

impl LevelZero {
    /// `zetMetricGroupGet` and `zetMetricGroupGetProperties` of each group.
    pub fn metric_groups(&self, device: Device) -> Result<Vec<MetricGroup>, ZeResult> {
        // SAFETY: `device` is live.
        let handles = unsafe { enumerate_with(self.metrics.group_get, device.0) }?;
        handles
            .into_iter()
            .map(|handle| {
                // SAFETY: the struct is plain data with a leading stype; `handle` came from
                // zetMetricGroupGet.
                let properties: ZetMetricGroupProperties = unsafe {
                    get_one(
                        self.metrics.group_get_properties,
                        handle,
                        Some(ZET_STRUCTURE_TYPE_METRIC_GROUP_PROPERTIES),
                    )
                }?;
                Ok(MetricGroup {
                    handle,
                    name: c_text(&properties.name),
                    description: c_text(&properties.description),
                    sampling: properties.sampling_type,
                    domain: properties.domain,
                    metric_count: properties.metric_count,
                })
            })
            .collect()
    }
}

impl Context<'_> {
    /// `zetContextActivateMetricGroups` with `groups` on `device`; an empty list deactivates them.
    #[must_use]
    pub fn activate_metric_groups(&self, device: Device, groups: &[&MetricGroup]) -> ZeResult {
        let Some(activate) = self.ze.metrics.activate else { return ZE_RESULT_MISSING_ENTRY_POINT };
        let mut handles: Vec<Handle> = groups.iter().map(|group| group.handle).collect();
        let count = u32::try_from(handles.len()).unwrap_or(u32::MAX);
        let array = if handles.is_empty() { std::ptr::null_mut() } else { handles.as_mut_ptr() };
        // SAFETY: the context and device are live, and `array` is NULL or holds `count` group
        // handles from zetMetricGroupGet.
        unsafe { activate(self.handle, device.0, count, array) }
    }

    /// `zetMetricStreamerOpen` of an active time-based `group`, sampling every `period_ns`, with no
    /// notification event.
    pub fn open_metric_streamer(
        &self,
        device: Device,
        group: &MetricGroup,
        period_ns: u32,
    ) -> Result<MetricStreamer<'_>, ZeResult> {
        let open = self.ze.metrics.streamer_open.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let mut desc = ZetMetricStreamerDesc {
            stype: ZET_STRUCTURE_TYPE_METRIC_STREAMER_DESC,
            p_next: std::ptr::null(),
            notify_every_n_reports: 32_768,
            sampling_period: period_ns,
        };
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: the context, device and group are live, `desc` and `handle` are live for the call,
        // and a NULL event is allowed.
        let result = unsafe {
            open(self.handle, device.0, group.handle, &raw mut desc, std::ptr::null_mut(), &raw mut handle)
        };
        succeeded(result)?;
        Ok(MetricStreamer { context: self, handle })
    }

    /// `zetMetricQueryPoolCreate` of `count` performance queries of an active event-based `group`.
    pub fn create_metric_query_pool(
        &self,
        device: Device,
        group: &MetricGroup,
        count: u32,
    ) -> Result<MetricQueryPool<'_>, ZeResult> {
        let create = self.ze.metrics.query_pool_create.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let desc = ZetMetricQueryPoolDesc {
            stype: ZET_STRUCTURE_TYPE_METRIC_QUERY_POOL_DESC,
            p_next: std::ptr::null(),
            pool_type: ZET_METRIC_QUERY_POOL_TYPE_PERFORMANCE,
            count,
        };
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: the context, device and group are live, and `desc` and `handle` are live for the
        // call.
        succeeded(unsafe { create(self.handle, device.0, group.handle, &raw const desc, &raw mut handle) })?;
        Ok(MetricQueryPool { context: self, handle })
    }
}

impl MetricStreamer<'_> {
    /// `zetMetricStreamerReadData` of every report collected so far; the number of raw bytes read.
    pub fn read(&self) -> Result<usize, ZeResult> {
        let read = self.context.ze.metrics.streamer_read_data.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let mut size = 0usize;
        // SAFETY: the streamer is live; a NULL buffer asks for the size only.
        succeeded(unsafe { read(self.handle, u32::MAX, &raw mut size, std::ptr::null_mut()) })?;
        let mut data = vec![0u8; size];
        // SAFETY: `data` holds `size` writable bytes.
        succeeded(unsafe { read(self.handle, u32::MAX, &raw mut size, data.as_mut_ptr()) })?;
        Ok(size.min(data.len()))
    }
}

impl MetricQueryPool<'_> {
    /// `zetMetricQueryCreate` of query `index`.
    pub fn create_query(&self, index: u32) -> Result<MetricQuery<'_>, ZeResult> {
        let create = self.context.ze.metrics.query_create.ok_or(ZE_RESULT_MISSING_ENTRY_POINT)?;
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: the pool is live and `handle` is live for the call.
        succeeded(unsafe { create(self.handle, index, &raw mut handle) })?;
        Ok(MetricQuery { pool: self, handle })
    }
}

impl Drop for MetricStreamer<'_> {
    fn drop(&mut self) {
        if let Some(close) = self.context.ze.metrics.streamer_close {
            // SAFETY: the handle came from zetMetricStreamerOpen and is closed once.
            unsafe { close(self.handle) };
        }
    }
}

impl Drop for MetricQueryPool<'_> {
    fn drop(&mut self) {
        if let Some(destroy) = self.context.ze.metrics.query_pool_destroy {
            // SAFETY: the handle came from zetMetricQueryPoolCreate; its queries borrow it and are
            // gone by now.
            unsafe { destroy(self.handle) };
        }
    }
}

impl Drop for MetricQuery<'_> {
    fn drop(&mut self) {
        if let Some(destroy) = self.pool.context.ze.metrics.query_destroy {
            // SAFETY: the handle came from zetMetricQueryCreate and is destroyed once.
            unsafe { destroy(self.handle) };
        }
    }
}
