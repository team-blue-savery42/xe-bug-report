// SPDX-License-Identifier: MIT
//! `tools/level-zero.txt`: the drivers, devices and Sysman state as Level Zero reports them.
//!
//! It answers what `xpu-smi` answers where `xpu-smi` is not installed (most client and Arch
//! systems): which driver version and IP version the runtime sees, the PCI address of each device
//! (to match `--device`), its memories and engine groups, and from Sysman the reset state,
//! firmware versions, throttle reasons, memory health and temperatures. Nothing is submitted to the
//! GPU and nothing is changed: only property and state queries are made.
//!
//! Like `--probe` on Linux it runs in a child process, this executable started again
//! with [`CHILD_ARG`], killed with its process group after [`CHILD_DEADLINE`]; a driver that hangs
//! in initialisation costs only the child. The child runs with the loader's own logging switched
//! on ([`LOADER_LOG_ENV`]); those lines say which driver libraries the loader found, loaded or
//! rejected and why, and are kept in a section of their own. The child prints one tab-separated
//! line per fact, flushed at once:
//!
//! ```text
//! loader  ok | error <dlerror text>
//! fact    <section> <key> <value>
//! call    <section> <function> <code>
//! end
//! ```

use std::fmt::Write as _;
use std::io::Write;
use std::time::Duration;

use crate::bundle::source::Produced;
use crate::sys::level_zero::{
    Device, Driver, Firmware, FrequencyDomain, LOADER, LevelZero, MemoryModule, MemoryProperties, PciAddress,
    PciSpeed, SysmanDevice, TemperatureSensor, ZE_INIT_FLAG_GPU_ONLY, ZE_RESULT_MISSING_ENTRY_POINT,
    ZE_RESULT_SUCCESS, ZeResult,
};
use crate::units::Bytes;

use super::{ChildEnd, ChildSource, describe_result};

/// The argument that makes the executable run the enumeration child instead of a collection.
pub const CHILD_ARG: &str = "--level-zero-info-child";
/// How long the child may run before it is killed with its process group.
pub const CHILD_DEADLINE: Duration = Duration::from_secs(15);
/// Time the source gets: the child's deadline, the kill and reap, and starting it.
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(CHILD_DEADLINE.as_secs() + 10);
/// Largest child output kept, loader log included.
const OUTPUT_MAX: Bytes = Bytes::kib(256);
/// The enumeration child as a source.
const ENUMERATION: ChildSource = ChildSource {
    name: "enumeration",
    task: "enumeration",
    arg: CHILD_ARG,
    env: LOADER_LOG_ENV,
    output_max: OUTPUT_MAX,
};
/// The loader's logging switches, set in the child's environment: debug-level logging to the
/// console (never to a file), and the older debug trace of the driver search.
pub const LOADER_LOG_ENV: &[(&str, &str)] = &[
    ("ZEL_ENABLE_LOADER_LOGGING", "1"),
    ("ZEL_LOADER_LOGGING_LEVEL", "debug"),
    ("ZEL_LOADER_LOG_CONSOLE", "1"),
    ("ZE_ENABLE_LOADER_DEBUG_TRACE", "1"),
];
/// The section of the loader's own facts and calls.
pub(super) const LOADER_SECTION: &str = "loader";
/// The section of `zesInit` and the Sysman driver list.
const SYSMAN_SECTION: &str = "sysman";

// ---- value formatting (pure) --------------------------------------------------------------------

/// `ZE_DEVICE_PROPERTY_FLAG_SUBDEVICE`.
const DEVICE_FLAG_SUBDEVICE: u32 = 1 << 1;
/// The `*_FORCE_UINT32` end marker of every Level Zero enum, which a driver returns for a field it
/// does not know.
const ENUM_UNKNOWN: u32 = 0x7fff_ffff;

/// The field of `value` that is `bits` wide and starts at bit `shift`.
const fn bit_field(value: u32, shift: u32, bits: u32) -> u32 {
    (value >> shift) & ((1 << bits) - 1)
}

/// The names of the set bits of `value`, `names[n]` for bit `n`; unknown bits as one hex value;
/// `none` for zero.
#[must_use]
pub fn flag_names(value: u32, names: &[&str]) -> String {
    let known_mask =
        u32::try_from(names.len()).ok().and_then(|n| 1u32.checked_shl(n)).map_or(u32::MAX, |bit| bit - 1);
    let unknown = value & !known_mask;
    let parts: Vec<String> = names
        .iter()
        .zip(0..u32::BITS)
        .filter(|&(_, bit)| value >> bit & 1 == 1)
        .map(|(name, _)| (*name).to_owned())
        .chain((unknown != 0).then(|| format!("{unknown:#x}")))
        .collect();
    if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
}

/// `names[value]`, `unknown` for the end marker, or the number when it has no name.
#[must_use]
pub fn enum_name(value: u32, names: &[&str]) -> String {
    if value == ENUM_UNKNOWN {
        return "unknown".to_owned();
    }
    usize::try_from(value)
        .ok()
        .and_then(|at| names.get(at))
        .map_or_else(|| value.to_string(), |n| (*n).to_owned())
}

/// A signed count where a negative value means unknown.
fn known(value: i32) -> String {
    if value < 0 { "?".to_owned() } else { value.to_string() }
}

/// `driverVersion`: the raw value, and the compute runtime's encoding of it (major in bits 31..24,
/// minor in 23..16, build in 15..0; the build is the last field of the release, `26.40.40196`).
#[must_use]
pub fn driver_version(version: u32) -> String {
    format!(
        "{version} ({version:#x}; {}.{}.{} as major.minor.build)",
        bit_field(version, 24, 8),
        bit_field(version, 16, 8),
        bit_field(version, 0, 16)
    )
}

/// `ze_device_property_flags_t`.
pub const DEVICE_FLAGS: &[&str] = &["integrated", "sub-device", "ECC", "on-demand paging"];
/// `ze_command_queue_group_property_flags_t`.
pub const QUEUE_GROUP_FLAGS: &[&str] = &["compute", "copy", "cooperative kernels", "metrics"];
/// `ze_device_type_t`, from 0.
pub const DEVICE_TYPES: &[&str] = &["0", "GPU", "CPU", "FPGA", "MCA", "VPU"];
/// `zes_reset_reason_flags_t`.
pub const RESET_REASONS: &[&str] = &["wedged", "repair"];
/// `zes_repair_status_t`.
pub const REPAIR_STATUS: &[&str] = &["unsupported", "not performed", "performed"];
/// `zes_pci_link_status_t`.
pub const PCI_LINK_STATUS: &[&str] = &["unknown", "good", "quality issues", "stability issues"];
/// `zes_pci_link_qual_issue_flags_t`.
pub const PCI_QUALITY_ISSUES: &[&str] = &["replays", "speed"];
/// `zes_pci_link_stab_issue_flags_t`.
pub const PCI_STABILITY_ISSUES: &[&str] = &["retraining"];
/// `zes_freq_throttle_reason_flags_t`.
pub const THROTTLE_REASONS: &[&str] = &[
    "average power cap",
    "burst power cap",
    "current limit",
    "thermal limit",
    "PSU alert",
    "software range",
    "hardware range",
    "voltage",
    "thermal",
    "power",
];
/// `zes_freq_domain_t`.
pub const FREQUENCY_DOMAINS: &[&str] = &["GPU", "memory", "media"];
/// `zes_mem_type_t`.
pub const MEMORY_TYPES: &[&str] = &[
    "HBM", "DDR", "DDR3", "DDR4", "DDR5", "LPDDR", "LPDDR3", "LPDDR4", "LPDDR5", "SRAM", "L1", "L3", "GRF",
    "SLM", "GDDR4", "GDDR5", "GDDR5X", "GDDR6", "GDDR6X", "GDDR7", "LPDDR5X", "HBM2", "DDR2", "HBM2E",
    "HBM3", "HBM3E", "HBM4", "LPDDR6",
];
/// `zes_mem_loc_t`.
pub const MEMORY_LOCATIONS: &[&str] = &["system", "device"];
/// `zes_mem_health_t`.
pub const MEMORY_HEALTH: &[&str] = &["unknown", "ok", "degraded", "critical", "replace"];
/// `zes_temp_sensors_t`.
pub const TEMPERATURE_SENSORS: &[&str] = &[
    "global",
    "GPU",
    "memory",
    "global minimum",
    "GPU minimum",
    "memory minimum",
    "GPU board",
    "GPU board minimum",
    "voltage regulator",
    "composite",
    "GPU board (single)",
    "voltage regulator (single)",
];

/// `ZE_MAKE_VERSION(major, minor)` as `major.minor`.
#[must_use]
pub fn api_version(version: u32) -> String {
    format!("{}.{}", bit_field(version, 16, 16), bit_field(version, 0, 16))
}

/// A device IP version: the raw value and its architecture (bits 31..22), release (21..14) and
/// revision (5..0), the layout of the GMD ID the compute runtime reports.
#[must_use]
pub fn ip_version(version: u32) -> String {
    format!(
        "{version:#010x} ({}.{}.{})",
        bit_field(version, 22, 10),
        bit_field(version, 14, 8),
        bit_field(version, 0, 6)
    )
}

/// A PCI address as `dddd:bb:dd.f`.
#[must_use]
pub fn pci_address(address: &PciAddress) -> String {
    format!("{:04x}:{:02x}:{:02x}.{:x}", address.domain, address.bus, address.device, address.function)
}

/// A link as `Gen 4 x16, 31.5 GB/s`; -1 fields are unknown.
#[must_use]
pub fn pci_speed(speed: &PciSpeed) -> String {
    let mut text = format!("Gen {} x{}", known(speed.generation), known(speed.width));
    if let Ok(bandwidth) = u64::try_from(speed.max_bandwidth) {
        let _ = write!(text, ", {}/s", Bytes(bandwidth).human());
    }
    text
}

/// A frequency in MHz; Sysman reports -1 for unknown.
#[must_use]
pub fn mhz(value: f64) -> String {
    if value < 0.0 || !value.is_finite() { "unknown".to_owned() } else { format!("{value:.0} MHz") }
}

/// [`describe_result`], or what an entry point the loader lacks means.
#[must_use]
pub fn describe_call(code: ZeResult) -> String {
    if code == ZE_RESULT_MISSING_ENTRY_POINT {
        "not exported by this loader".to_owned()
    } else {
        describe_result(code)
    }
}

/// ` (sub-device n)` when a Sysman component sits on one.
fn on_subdevice(subdevice: Option<u32>) -> String {
    subdevice.map_or_else(String::new, |id| format!(" (sub-device {id})"))
}

// ---- the child ----------------------------------------------------------------------------------

/// A text field of a protocol line: tabs and line breaks become blanks.
pub(super) fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// Writes protocol lines, each flushed at once so a kill loses nothing written before.
pub(super) struct Emitter<'a> {
    pub(super) out: &'a mut dyn Write,
}

impl Emitter<'_> {
    pub(super) fn line(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
        let _ = self.out.flush();
    }

    pub(super) fn fact(&mut self, section: &str, key: &str, value: &str) {
        self.line(&format!("fact\t{}\t{}\t{}", field(section), field(key), field(value)));
    }

    pub(super) fn call(&mut self, section: &str, function: &str, code: ZeResult) {
        self.line(&format!("call\t{}\t{}\t{code}", field(section), field(function)));
    }

    /// The fact `key` from `result`, or a call line for `function` when it failed.
    pub(super) fn fact_or_call<T>(
        &mut self,
        section: &str,
        key: &str,
        function: &str,
        result: Result<T, ZeResult>,
        format: impl FnOnce(T) -> String,
    ) {
        match result {
            Ok(value) => self.fact(section, key, &format(value)),
            Err(code) => self.call(section, function, code),
        }
    }

    /// The count of a list and one fact per entry, or a call line when the list failed.
    fn list<T, I>(
        &mut self,
        section: &str,
        kind: &Kind,
        list: Result<I, ZeResult>,
        format: impl Fn(&T) -> String,
    ) where
        I: IntoIterator<Item = Result<T, ZeResult>>,
        I::IntoIter: ExactSizeIterator,
    {
        let items = match list {
            Ok(items) => items.into_iter(),
            Err(code) => {
                self.call(section, kind.enumerate, code);
                return;
            }
        };
        self.fact(section, kind.count, &items.len().to_string());
        for (i, item) in items.enumerate() {
            self.fact_or_call(section, &format!("{} {i}", kind.item), kind.properties, item, |value| {
                format(&value)
            });
        }
    }
}

/// A kind of listed object: what its count and each entry are called, and the calls that list
/// them and read each one.
struct Kind {
    count: &'static str,
    item: &'static str,
    enumerate: &'static str,
    properties: &'static str,
}

impl Kind {
    /// A kind whose entries come with the list itself.
    const fn listed(count: &'static str, item: &'static str, call: &'static str) -> Self {
        Self { count, item, enumerate: call, properties: call }
    }
}

const MEMORIES: Kind = Kind::listed("memories", "memory", "zeDeviceGetMemoryProperties");
const QUEUE_GROUPS: Kind =
    Kind::listed("queue groups", "queue group", "zeDeviceGetCommandQueueGroupProperties");
const FIRMWARES: Kind = Kind {
    count: "firmwares",
    item: "firmware",
    enumerate: "zesDeviceEnumFirmwares",
    properties: "zesFirmwareGetProperties",
};
const FREQUENCY_DOMAINS_KIND: Kind = Kind {
    count: "frequency domains",
    item: "frequency",
    enumerate: "zesDeviceEnumFrequencyDomains",
    properties: "zesFrequencyGetProperties",
};
const MEMORY_MODULES: Kind = Kind {
    count: "memory modules",
    item: "memory",
    enumerate: "zesDeviceEnumMemoryModules",
    properties: "zesMemoryGetProperties",
};
const TEMPERATURE_SENSORS_KIND: Kind = Kind {
    count: "temperature sensors",
    item: "temperature",
    enumerate: "zesDeviceEnumTemperatureSensors",
    properties: "zesTemperatureGetProperties",
};

/// The enumeration child: loads Level Zero, queries every driver and device, then Sysman, and
/// writes the protocol to `out`. Returns the exit code (0 whenever the protocol was written to the
/// end).
pub fn child_main(out: &mut dyn Write) -> i32 {
    child_protocol(out, describe_all)
}

/// The frame of every Level Zero child: loads Level Zero, runs `body` when it loaded, and writes
/// `end`. Returns the exit code, 0.
pub(super) fn child_protocol(out: &mut dyn Write, body: impl FnOnce(&LevelZero, &mut Emitter<'_>)) -> i32 {
    let mut emit = Emitter { out };
    match LevelZero::load() {
        Ok(ze) => body(&ze, &mut emit),
        Err(error) => emit.line(&format!("loader\terror\t{}", field(&error))),
    }
    emit.line("end");
    0
}

/// Reports the loaded loader and initializes Level Zero for GPUs; whether that succeeded.
pub(super) fn init_gpu(ze: &LevelZero, emit: &mut Emitter<'_>) -> bool {
    emit.line("loader\tok");
    if let Some(file) = ze.file() {
        emit.fact(LOADER_SECTION, "file", file);
    }
    let result = ze.init(ZE_INIT_FLAG_GPU_ONLY);
    emit.call(LOADER_SECTION, "zeInit(ZE_INIT_FLAG_GPU_ONLY)", result);
    result == ZE_RESULT_SUCCESS
}

/// Runs `check` on every device of every driver, with the device's section, `device <d>.<n>`.
pub(super) fn each_device(
    ze: &LevelZero,
    emit: &mut Emitter<'_>,
    check: impl Fn(&LevelZero, Driver, Device, &str, &mut Emitter<'_>),
) {
    let drivers = match ze.drivers() {
        Ok(drivers) => drivers,
        Err(code) => return emit.call(LOADER_SECTION, "zeDriverGet", code),
    };
    for (d, driver) in drivers.into_iter().enumerate() {
        match ze.devices(driver) {
            Ok(devices) => {
                for (n, device) in devices.into_iter().enumerate() {
                    check(ze, driver, device, &format!("device {d}.{n}"), emit);
                }
            }
            Err(code) => emit.call(&format!("driver {d}"), "zeDeviceGet", code),
        }
    }
}

/// Everything after the loader loaded: `zeInit`, every driver and device, then Sysman.
fn describe_all(ze: &LevelZero, emit: &mut Emitter<'_>) {
    if !init_gpu(ze, emit) {
        return;
    }
    match ze.drivers() {
        Ok(drivers) => {
            emit.fact(LOADER_SECTION, "drivers", &drivers.len().to_string());
            for (d, driver) in drivers.into_iter().enumerate() {
                describe_driver(ze, driver, d, emit);
            }
        }
        Err(code) => emit.call(LOADER_SECTION, "zeDriverGet", code),
    }
    describe_sysman(ze, emit);
}

/// The facts of one driver and of each of its devices.
fn describe_driver(ze: &LevelZero, driver: Driver, d: usize, emit: &mut Emitter<'_>) {
    let section = format!("driver {d}");
    emit.fact_or_call(
        &section,
        "API version",
        "zeDriverGetApiVersion",
        ze.driver_api_version(driver),
        api_version,
    );
    emit.fact_or_call(
        &section,
        "driver version",
        "zeDriverGetProperties",
        ze.driver_version(driver),
        driver_version,
    );
    match ze.devices(driver) {
        Ok(devices) => {
            emit.fact(&section, "devices", &devices.len().to_string());
            for (n, device) in devices.into_iter().enumerate() {
                describe_device(ze, device, &format!("device {d}.{n}"), emit);
            }
        }
        Err(code) => emit.call(&section, "zeDeviceGet", code),
    }
}

/// The facts of one device: properties, IP version, PCI address, sub-devices, memories and engine
/// groups.
fn describe_device(ze: &LevelZero, device: Device, section: &str, emit: &mut Emitter<'_>) {
    match ze.device_details(device) {
        Ok(details) => {
            let base = &details.base;
            emit.fact(section, "name", &base.name);
            emit.fact(section, "type", &enum_name(base.device_type, DEVICE_TYPES));
            emit.fact(section, "vendor id", &format!("{:#06x}", base.vendor_id));
            emit.fact(section, "device id", &format!("{:#06x}", base.device_id));
            emit.fact(section, "flags", &flag_names(details.flags, DEVICE_FLAGS));
            if details.flags & DEVICE_FLAG_SUBDEVICE != 0 {
                emit.fact(section, "sub-device id", &details.subdevice_id.to_string());
            }
            emit.fact(section, "core clock", &format!("{} MHz", details.core_clock_rate));
            emit.fact(
                section,
                "maxMemAllocSize",
                &format!("{} = {}", base.max_mem_alloc_size, Bytes(base.max_mem_alloc_size).human()),
            );
            emit.fact(section, "max hardware contexts", &details.max_hardware_contexts.to_string());
            let eus = u64::from(details.num_slices)
                * u64::from(details.num_subslices_per_slice)
                * u64::from(details.num_eus_per_subslice);
            emit.fact(
                section,
                "topology",
                &format!(
                    "{} slices x {} subslices x {} EUs = {eus} EUs, {} threads per EU, SIMD{}",
                    details.num_slices,
                    details.num_subslices_per_slice,
                    details.num_eus_per_subslice,
                    details.num_threads_per_eu,
                    details.physical_eu_simd_width
                ),
            );
        }
        Err(code) => emit.call(section, "zeDeviceGetProperties", code),
    }
    emit.fact_or_call(
        section,
        "IP version",
        "zeDeviceGetProperties(ze_device_ip_version_ext_t)",
        ze.device_ip_version(device),
        ip_version,
    );
    emit.fact_or_call(
        section,
        "PCI",
        "zeDevicePciGetPropertiesExt",
        ze.device_pci(device),
        |(address, speed)| format!("{}, max {}", pci_address(&address), pci_speed(&speed)),
    );
    emit.fact_or_call(section, "sub-devices", "zeDeviceGetSubDevices", ze.sub_devices(device), |list| {
        list.len().to_string()
    });
    emit.list(
        section,
        &MEMORIES,
        ze.memory_properties(device).map(|list| list.into_iter().map(Ok)),
        memory_text,
    );
    emit.list(
        section,
        &QUEUE_GROUPS,
        ze.queue_groups(device).map(|list| list.into_iter().map(Ok)),
        |group| format!("{}; {} queues", flag_names(group.flags, QUEUE_GROUP_FLAGS), group.num_queues),
    );
}

fn memory_text(memory: &MemoryProperties) -> String {
    let name = if memory.name.is_empty() { "(unnamed)" } else { memory.name.as_str() };
    format!(
        "{name}: {} total, {} MHz, {}-bit bus",
        Bytes(memory.total_size).human(),
        memory.max_clock_rate,
        memory.max_bus_width
    )
}

/// `zesInit` and the Sysman view of every device. Each query is optional: a failure is recorded
/// and the next one runs.
fn describe_sysman(ze: &LevelZero, emit: &mut Emitter<'_>) {
    let result = ze.sysman_init(0);
    emit.call(SYSMAN_SECTION, "zesInit", result);
    if result != ZE_RESULT_SUCCESS {
        return;
    }
    let drivers = match ze.sysman_drivers() {
        Ok(drivers) => drivers,
        Err(code) => {
            emit.call(SYSMAN_SECTION, "zesDriverGet", code);
            return;
        }
    };
    emit.fact(SYSMAN_SECTION, "drivers", &drivers.len().to_string());
    for (d, driver) in drivers.into_iter().enumerate() {
        let devices = match ze.sysman_devices(driver) {
            Ok(devices) => devices,
            Err(code) => {
                emit.call(SYSMAN_SECTION, "zesDeviceGet", code);
                continue;
            }
        };
        for (n, device) in devices.into_iter().enumerate() {
            describe_sysman_device(ze, device, &format!("sysman device {d}.{n}"), emit);
        }
    }
}

/// The Sysman facts of one device.
fn describe_sysman_device(ze: &LevelZero, device: SysmanDevice, section: &str, emit: &mut Emitter<'_>) {
    emit.fact_or_call(
        section,
        "PCI address",
        "zesDevicePciGetProperties",
        ze.sysman_pci_address(device),
        |a| pci_address(&a),
    );
    emit.fact_or_call(section, "state", "zesDeviceGetState", ze.sysman_state(device), |state| {
        format!(
            "reset required: {}; repair: {}",
            flag_names(state.reset_reasons, RESET_REASONS),
            enum_name(state.repaired, REPAIR_STATUS)
        )
    });
    emit.fact_or_call(section, "PCI link", "zesDevicePciGetState", ze.sysman_pci_state(device), |state| {
        format!(
            "{}, {}; quality issues: {}; stability issues: {}",
            enum_name(state.status, PCI_LINK_STATUS),
            pci_speed(&state.speed),
            flag_names(state.quality_issues, PCI_QUALITY_ISSUES),
            flag_names(state.stability_issues, PCI_STABILITY_ISSUES)
        )
    });
    emit.list(section, &FIRMWARES, ze.sysman_firmwares(device), firmware_text);
    emit.list(section, &FREQUENCY_DOMAINS_KIND, ze.sysman_frequencies(device), frequency_text);
    emit.list(section, &MEMORY_MODULES, ze.sysman_memory(device), memory_module_text);
    emit.list(section, &TEMPERATURE_SENSORS_KIND, ze.sysman_temperatures(device), temperature_text);
}

/// A state query's value, or the call and its result when it failed.
fn state_or_call<T>(state: Result<T, ZeResult>, function: &str, format: impl FnOnce(T) -> String) -> String {
    state.map_or_else(|code| format!("{function}: {}", describe_call(code)), format)
}

fn firmware_text(firmware: &Firmware) -> String {
    format!("{} {}{}", firmware.name, firmware.version, on_subdevice(firmware.subdevice))
}

fn frequency_text(domain: &FrequencyDomain) -> String {
    let state = state_or_call(domain.state, "zesFrequencyGetState", |s| {
        format!(
            "actual {}, request {}, efficient {}, TDP {}; throttled by: {}",
            mhz(s.actual),
            mhz(s.request),
            mhz(s.efficient),
            mhz(s.tdp),
            flag_names(s.throttle_reasons, THROTTLE_REASONS)
        )
    });
    format!(
        "{}{}: range {} to {}; {state}",
        enum_name(domain.domain, FREQUENCY_DOMAINS),
        on_subdevice(domain.subdevice),
        mhz(domain.min),
        mhz(domain.max)
    )
}

fn memory_module_text(module: &MemoryModule) -> String {
    let state = state_or_call(module.state, "zesMemoryGetState", |s| {
        format!(
            "health {}, {} free of {}",
            enum_name(s.health, MEMORY_HEALTH),
            Bytes(s.free).human(),
            Bytes(s.size).human()
        )
    });
    format!(
        "{} in {}{}: physical {}, bus width {}, {} channels; {state}",
        enum_name(module.memory_type, MEMORY_TYPES),
        enum_name(module.location, MEMORY_LOCATIONS),
        on_subdevice(module.subdevice),
        Bytes(module.physical_size).human(),
        known(module.bus_width),
        known(module.channels)
    )
}

fn temperature_text(sensor: &TemperatureSensor) -> String {
    let current = state_or_call(sensor.current, "zesTemperatureGetState", |value| format!("{value:.1} C"));
    format!(
        "{}{}: {current} (max {:.0} C)",
        enum_name(sensor.sensor, TEMPERATURE_SENSORS),
        on_subdevice(sensor.subdevice),
        sensor.max
    )
}

// ---- the parent ---------------------------------------------------------------------------------

/// One entry of a section, in the order the child wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Fact(String, String),
    Call(String, ZeResult),
}

/// What the child printed, parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InfoReport {
    /// None: no loader line; Some(Err(text)): `dlopen` failed.
    pub loader: Option<Result<(), String>>,
    /// Sections in the order they first appeared, with their entries.
    pub sections: Vec<(String, Vec<Entry>)>,
    /// Every line that is not part of the protocol: the loader's own log.
    pub log: Vec<String>,
    /// The child wrote its last line.
    pub ended: bool,
}

impl InfoReport {
    fn push(&mut self, section: &str, entry: Entry) {
        if let Some((_, entries)) = self.sections.iter_mut().find(|(name, _)| name == section) {
            entries.push(entry);
        } else {
            self.sections.push((section.to_owned(), vec![entry]));
        }
    }

    /// The code of `function` in `section`, when the child reported it.
    pub(super) fn call(&self, section: &str, function: &str) -> Option<ZeResult> {
        self.sections.iter().find(|(name, _)| name == section).and_then(|(_, entries)| {
            entries.iter().find_map(|entry| match entry {
                Entry::Call(f, code) if f == function => Some(*code),
                _ => None,
            })
        })
    }

    fn count(&self, prefix: &str) -> usize {
        self.sections.iter().filter(|(name, _)| name.starts_with(prefix)).count()
    }
}

/// Parses the child's output. Protocol lines are recognised by their keyword and field count;
/// every other non-empty line is loader log.
#[must_use]
pub fn parse_report(text: &str) -> InfoReport {
    let mut report = InfoReport::default();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["loader", "ok"] => report.loader = Some(Ok(())),
            ["loader", "error", error] => report.loader = Some(Err((*error).to_owned())),
            ["fact", section, key, value] => {
                report.push(section, Entry::Fact((*key).to_owned(), (*value).to_owned()));
            }
            ["call", section, function, code] => {
                if let Ok(code) = code.parse() {
                    report.push(section, Entry::Call((*function).to_owned(), code));
                }
            }
            ["end"] => report.ended = true,
            _ if !line.trim().is_empty() => report.log.push(line.trim_end().to_owned()),
            _ => {}
        }
    }
    report
}

/// The `result:` line of a child that did not finish, naming the section it was in; None when it
/// finished.
pub(super) fn unfinished(report: &InfoReport, end: &ChildEnd, deadline: Duration) -> Option<String> {
    let last = report.sections.last().map_or(LOADER_SECTION, |(name, _)| name.as_str());
    match end {
        ChildEnd::Killed => Some(format!("killed at the {} s deadline in {last}", deadline.as_secs())),
        ChildEnd::Ended(reason) => Some(format!("the child ended in {last}: {reason}")),
        ChildEnd::Finished => None,
    }
}

/// The `result:` line, without the prefix.
fn summary(report: &InfoReport, end: &ChildEnd, deadline: Duration) -> String {
    if let Some(Err(error)) = &report.loader {
        return format!("loader not found: {LOADER}: {error}");
    }
    if let Some(code) =
        report.call(LOADER_SECTION, "zeInit(ZE_INIT_FLAG_GPU_ONLY)").filter(|code| *code != ZE_RESULT_SUCCESS)
    {
        return format!("error: zeInit returned {}", describe_call(code));
    }
    if let Some(code) = report.call(LOADER_SECTION, "zeDriverGet").filter(|code| *code != ZE_RESULT_SUCCESS) {
        return format!("error: zeDriverGet returned {}", describe_call(code));
    }
    if let Some(line) = unfinished(report, end, deadline) {
        return line;
    }
    let sysman =
        report.call(SYSMAN_SECTION, "zesInit").map_or_else(|| "not queried".to_owned(), describe_call);
    format!(
        "{} devices on {} drivers; Sysman: {sysman}, {} devices",
        report.count("device "),
        report.count("driver "),
        report.count("sysman device ")
    )
}

/// The text of `tools/level-zero.txt`.
#[must_use]
pub fn format_report(report: &InfoReport, end: &ChildEnd, deadline: Duration, truncated: bool) -> String {
    let mut text = format!(
        "Level Zero enumeration: drivers, devices and Sysman state as the loader reports them; no work is \
         submitted. In a child process killed after {} s.\n\nresult: {}\n",
        deadline.as_secs(),
        summary(report, end, deadline)
    );
    format_body(&mut text, report, end, deadline);
    format_log(&mut text, report, "loader log", LOADER_LOG_ENV, truncated.then_some(OUTPUT_MAX));
    text
}

/// The loader line, every section with its facts and calls, and how the child ended.
pub(super) fn format_body(text: &mut String, report: &InfoReport, end: &ChildEnd, deadline: Duration) {
    let _ = writeln!(
        text,
        "\n[{LOADER_SECTION}]\n  {}",
        match &report.loader {
            None => format!("{LOADER}: (no answer)"),
            Some(Ok(())) => format!("{LOADER} loaded"),
            Some(Err(error)) => format!("{LOADER} not loaded: {error}"),
        }
    );
    for (name, entries) in &report.sections {
        if name != LOADER_SECTION {
            let _ = writeln!(text, "\n[{name}]");
        }
        for entry in entries {
            let _ = match entry {
                Entry::Fact(key, value) => writeln!(text, "  {key}: {value}"),
                Entry::Call(function, code) => writeln!(text, "  {function}: {}", describe_call(*code)),
            };
        }
    }
    match end {
        ChildEnd::Finished => {}
        ChildEnd::Killed => {
            let _ =
                writeln!(text, "\nThe child did not finish within {} s and was killed.", deadline.as_secs());
        }
        ChildEnd::Ended(reason) => {
            let _ = writeln!(text, "\nThe child ended before finishing: {reason}.");
        }
    }
}

/// The `[<title>] (with <env>)` section of the lines the child printed outside the protocol, and a
/// note when the output was cut at `cut_at`.
pub(super) fn format_log(
    text: &mut String,
    report: &InfoReport,
    title: &str,
    env: &[(&str, &str)],
    cut_at: Option<Bytes>,
) {
    let _ = write!(text, "\n[{title}] (with");
    for (name, value) in env {
        let _ = write!(text, " {name}={value}");
    }
    text.push_str(")\n");
    if report.log.is_empty() {
        text.push_str("  (none)\n");
    }
    for line in &report.log {
        let _ = writeln!(text, "  {line}");
    }
    if let Some(limit) = cut_at {
        let _ = writeln!(text, "  (output cut at {})", limit.human());
    }
}

/// Runs `argv` as the enumeration child with `deadline` and the loader log switched on, and turns
/// what it printed into the report.
#[must_use]
pub fn enumerate_with(rel_path: &str, argv: &[String], deadline: Duration) -> Produced {
    ENUMERATION.run(rel_path, argv, deadline, |report, end, truncated| {
        format_report(report, end, deadline, truncated)
    })
}

/// The `tools/level-zero.txt` source: runs this executable as the enumeration child.
#[must_use]
pub fn level_zero_info(rel_path: &str) -> Vec<Produced> {
    match ENUMERATION.self_argv(rel_path) {
        Ok(argv) => vec![enumerate_with(rel_path, &argv, CHILD_DEADLINE)],
        Err(out) => vec![out],
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "info_tests.rs"]
mod tests;
