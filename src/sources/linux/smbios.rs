// SPDX-License-Identifier: MIT
//! The SMBIOS structure table (DMTF DSP0134) decoded to text: BIOS, system, board, processors,
//! PCI slots, memory and the IPMI interface.
//!
//! The table is parsed here instead of running `dmidecode`. Serial numbers, asset tags and the
//! system UUID are never read out of a structure; `system/dmi-serials/` is the opt-in home of those.

use std::fmt::Write as _;
use std::path::Path;

use crate::bundle::source::{Gate, Keep, Produced, ReadOutcome, Reader, Status};
use crate::units::Bytes;

use super::debugfs::{collected, needs_text, skipped};
use super::probes::read_text;

/// The raw structure table; root only.
const TABLE: &str = "/sys/firmware/dmi/tables/DMI";
const MEMINFO: &str = "/proc/meminfo";
/// A real table is a few tens of KiB.
const TABLE_MAX: Bytes = Bytes::mib(1);
const MEMINFO_MAX: Bytes = Bytes::kib(8);
/// Type 127: end of table.
const END_OF_TABLE: u8 = 127;
/// Size of the header common to every structure.
const HEADER_LEN: usize = 4;

/// `system/smbios.txt` from the kernel's copy of the table.
#[must_use]
pub fn smbios(reader: &dyn Reader, rel: &str) -> Produced {
    smbios_from(reader, rel, Path::new(TABLE), Path::new(MEMINFO))
}

/// [`smbios`] with the table and meminfo paths given.
fn smbios_from(reader: &dyn Reader, rel: &str, table: &Path, meminfo: &Path) -> Produced {
    let read = reader.read(table, TABLE_MAX, Keep::Head);
    match read.outcome {
        ReadOutcome::Read => {}
        ReadOutcome::Denied => return skipped(rel, needs_text(Gate::Root)),
        ReadOutcome::Missing => return skipped(rel, "no SMBIOS table (firmware exposes none)"),
        ReadOutcome::Failed => {
            let mut out = skipped(rel, read.error);
            out.status = Status::Failed;
            return out;
        }
    }
    let mem_total = read_text(reader, meminfo, MEMINFO_MAX)
        .and_then(|t| t.lines().find_map(|l| l.strip_prefix("MemTotal:").map(|v| v.trim().to_owned())));
    let mut out = decode(&read.data, mem_total.as_deref());
    if read.truncated {
        out.push_str("table larger than the read cap, cut\n");
    }
    collected(rel, out, TABLE)
}

/// One structure: its type, handle, formatted area (header included) and string set.
struct Structure<'a> {
    kind: u8,
    handle: u16,
    data: &'a [u8],
    strings: Vec<&'a [u8]>,
}

impl Structure<'_> {
    fn u8(&self, off: usize) -> Option<u8> {
        self.data.get(off).copied()
    }
    fn u16(&self, off: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.data.get(off..off + 2)?.try_into().ok()?))
    }
    fn u32(&self, off: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.data.get(off..off + 4)?.try_into().ok()?))
    }
    fn u64(&self, off: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.data.get(off..off + 8)?.try_into().ok()?))
    }
    /// The string whose 1-based index is at `off`: None when the structure is too short to have
    /// the field, `(none)` when the index is 0 or past the string set.
    fn string(&self, off: usize) -> Option<String> {
        let index = usize::from(self.u8(off)?);
        let text = index.checked_sub(1).and_then(|i| self.strings.get(i)).map(|s| clean(s));
        Some(text.filter(|t| !t.is_empty()).unwrap_or_else(|| "(none)".to_owned()))
    }
}

/// A string of the table as text: lossy, with control characters replaced.
fn clean(raw: &[u8]) -> String {
    let text: String =
        String::from_utf8_lossy(raw).chars().map(|c| if c.is_control() { '?' } else { c }).collect();
    text.trim().to_owned()
}

/// The structure at `off`, and the offset after its string set. None when it does not fit.
fn structure_at(buf: &[u8], off: usize) -> Option<(Structure<'_>, usize)> {
    let head = buf.get(off..off + HEADER_LEN)?;
    let len = usize::from(head[1]);
    if len < HEADER_LEN {
        return None;
    }
    let data = buf.get(off..off + len)?;
    let mut strings = Vec::new();
    let mut pos = off + len;
    if buf.get(pos..pos + 2)? == [0, 0] {
        pos += 2;
    } else {
        loop {
            let rest = buf.get(pos..)?;
            let end = rest.iter().position(|&b| b == 0)?;
            strings.push(&rest[..end]);
            pos += end + 1;
            if *buf.get(pos)? == 0 {
                pos += 1;
                break;
            }
        }
    }
    Some((Structure { kind: head[0], handle: u16::from_le_bytes([head[2], head[3]]), data, strings }, pos))
}

/// The memory the type 17 structures add up to.
#[derive(Default)]
struct Installed {
    kib: u64,
    /// Modules whose size field says unknown; they are not in `kib`.
    unknown: u32,
}

/// The text of a whole table. `mem_total` is the value of the `MemTotal` line of meminfo.
fn decode(buf: &[u8], mem_total: Option<&str>) -> String {
    let mut out = String::from("# SMBIOS structures; serial numbers, asset tags and the UUID are left out\n");
    let mut off = 0;
    let mut installed = Installed::default();
    while off < buf.len() {
        let Some((s, next)) = structure_at(buf, off) else {
            let _ = writeln!(out, "parse stopped at offset {off}");
            break;
        };
        if s.kind == END_OF_TABLE {
            break;
        }
        describe(&s, &mut out, &mut installed);
        off = next;
    }
    let _ = write!(out, "installed memory: {} MiB", installed.kib / 1024);
    if installed.unknown > 0 {
        let plural = if installed.unknown == 1 { "module" } else { "modules" };
        let _ = write!(out, " ({} {plural} of unknown size)", installed.unknown);
    }
    out.push('\n');
    let _ = writeln!(out, "MemTotal: {}", mem_total.unwrap_or("(unavailable)"));
    out
}

fn put(out: &mut String, name: &str, value: Option<String>) {
    if let Some(value) = value {
        let _ = writeln!(out, "  {name}: {value}");
    }
}

/// The entry of `table` for `code`, counting from `first`; the hex code when the table has none.
fn name_of(table: &[&str], first: u8, code: Option<u8>) -> Option<String> {
    let code = code?;
    Some(
        code.checked_sub(first)
            .and_then(|i| table.get(usize::from(i)))
            .map_or_else(|| format!("0x{code:02X}"), |n| (*n).to_owned()),
    )
}

/// Writes the block of one structure and adds a memory device to `installed`.
fn describe(s: &Structure<'_>, out: &mut String, installed: &mut Installed) {
    let title = match s.kind {
        0 => "BIOS",
        1 => "System",
        2 => "Baseboard",
        3 => "Chassis",
        4 => "Processor",
        9 => "System slot",
        16 => "Physical memory array",
        17 => "Memory device",
        38 => "IPMI device",
        other => {
            let _ = writeln!(out, "type {other} ({} bytes), not decoded", s.data.len());
            return;
        }
    };
    let _ = writeln!(out, "Type {}: {title} (handle 0x{:04X})", s.kind, s.handle);
    match s.kind {
        0 => bios(s, out),
        1 => {
            put(out, "Manufacturer", s.string(4));
            put(out, "Product", s.string(5));
            put(out, "Version", s.string(6));
            put(out, "SKU", s.string(0x19));
            put(out, "Family", s.string(0x1A));
        }
        2 => {
            put(out, "Manufacturer", s.string(4));
            put(out, "Product", s.string(5));
            put(out, "Version", s.string(6));
        }
        3 => {
            put(out, "Manufacturer", s.string(4));
            put(out, "Type", name_of(&CHASSIS, 1, s.u8(5).map(|t| t & 0x7F)));
        }
        4 => processor(s, out),
        9 => slot(s, out),
        16 => memory_array(s, out),
        17 => memory_device(s, out, installed),
        _ => ipmi(s, out),
    }
}

fn bios(s: &Structure<'_>, out: &mut String) {
    put(out, "Vendor", s.string(4));
    put(out, "Version", s.string(5));
    put(out, "Release date", s.string(8));
    let revision = |major: usize| {
        let (major, minor) = (s.u8(major)?, s.u8(major + 1)?);
        (major != 0xFF).then(|| format!("{major}.{minor}"))
    };
    put(out, "BIOS revision", revision(0x14));
    put(out, "Firmware revision", revision(0x16));
}

const CHASSIS: [&str; 36] = [
    "Other",
    "Unknown",
    "Desktop",
    "Low Profile Desktop",
    "Pizza Box",
    "Mini Tower",
    "Tower",
    "Portable",
    "Laptop",
    "Notebook",
    "Hand Held",
    "Docking Station",
    "All In One",
    "Sub Notebook",
    "Space-saving",
    "Lunch Box",
    "Main Server Chassis",
    "Expansion Chassis",
    "SubChassis",
    "Bus Expansion Chassis",
    "Peripheral Chassis",
    "RAID Chassis",
    "Rack Mount Chassis",
    "Sealed-case PC",
    "Multi-system chassis",
    "Compact PCI",
    "Advanced TCA",
    "Blade",
    "Blade Enclosure",
    "Tablet",
    "Convertible",
    "Detachable",
    "IoT Gateway",
    "Embedded PC",
    "Mini PC",
    "Stick PC",
];

fn processor(s: &Structure<'_>, out: &mut String) {
    put(out, "Socket", s.string(4));
    put(out, "Manufacturer", s.string(7));
    put(out, "Version", s.string(0x10));
    put(out, "Max speed", s.u16(0x14).map(|v| format!("{v} MHz")));
    put(out, "Current speed", s.u16(0x16).map(|v| format!("{v} MHz")));
    // The byte counts saturate at 255; the 16-bit fields hold the real number.
    let count = |byte: usize, wide: usize| {
        match s.u8(byte)? {
            0xFF => s.u16(wide).map(|v| v.to_string()),
            n => Some(n.to_string()),
        }
        .map(|v| if v == "0" { "unknown".to_owned() } else { v })
    };
    put(out, "Cores", count(0x23, 0x2A));
    put(out, "Threads", count(0x25, 0x2E));
}

/// The name of a slot type (PCI Express generations come in x1 to x16 variants).
fn slot_type(code: u8) -> String {
    const PLAIN: [&str; 19] = [
        "Other",
        "Unknown",
        "ISA",
        "MCA",
        "EISA",
        "PCI",
        "PC Card (PCMCIA)",
        "VL-VESA",
        "Proprietary",
        "Processor Card",
        "Proprietary Memory Card",
        "I/O Riser Card",
        "NuBus",
        "PCI - 66MHz Capable",
        "AGP",
        "AGP 2X",
        "AGP 4X",
        "PCI-X",
        "AGP 8X",
    ];
    // From 0x14 on: M.2, MXM, U.2, mini cards and OCP (DSP0134 3.x).
    const MODERN: [&str; 21] = [
        "M.2 Socket 1-DP (Mechanical Key A)",
        "M.2 Socket 1-SD (Mechanical Key E)",
        "M.2 Socket 2 (Mechanical Key B)",
        "M.2 Socket 3 (Mechanical Key M)",
        "MXM Type I",
        "MXM Type II",
        "MXM Type III (standard connector)",
        "MXM Type III-HE (high end)",
        "MXM Type IV",
        "MXM 3.0 Type A",
        "MXM 3.0 Type B",
        "PCI Express Gen 2 SFF-8639 (U.2)",
        "PCI Express Gen 3 SFF-8639 (U.2)",
        "PCI Express Mini 52-pin with bottom-side keep-outs",
        "PCI Express Mini 52-pin without bottom-side keep-outs",
        "PCI Express Mini 76-pin",
        "PCI Express Gen 4 SFF-8639 (U.2)",
        "PCI Express Gen 5 SFF-8639 (U.2)",
        "OCP NIC 3.0 Small Form Factor",
        "OCP NIC 3.0 Large Form Factor",
        "OCP NIC prior to 3.0",
    ];
    if let Some(name) = usize::from(code).checked_sub(1).and_then(|i| PLAIN.get(i)) {
        return (*name).to_owned();
    }
    if let Some(name) = code.checked_sub(0x14).and_then(|i| MODERN.get(usize::from(i))) {
        return (*name).to_owned();
    }
    match code {
        0x30 => return "CXL Flexbus 1.0".to_owned(),
        0xC4 => return "PCI Express Gen 6 and beyond".to_owned(),
        0xC5 => return "EDSFF E1.S, E1.L".to_owned(),
        0xC6 => return "EDSFF E3.S, E3.L".to_owned(),
        _ => {}
    }
    let generations = [(0xA5, 1), (0xAB, 2), (0xB1, 3), (0xB8, 4), (0xBE, 5)];
    for (first, generation) in generations {
        let Some(i) = code.checked_sub(first) else { continue };
        let widths = [None, Some(1), Some(2), Some(4), Some(8), Some(16)];
        if let Some(width) = widths.get(usize::from(i)) {
            return match (width, generation) {
                (None, 1) => "PCI Express".to_owned(),
                (None, g) => format!("PCI Express Gen {g}"),
                (Some(w), 1) => format!("PCI Express x{w}"),
                (Some(w), g) => format!("PCI Express Gen {g} x{w}"),
            };
        }
    }
    format!("0x{code:02X}")
}

fn slot(s: &Structure<'_>, out: &mut String) {
    const WIDTH: [&str; 14] = [
        "Other", "Unknown", "8 bit", "16 bit", "32 bit", "64 bit", "128 bit", "x1", "x2", "x4", "x8", "x12",
        "x16", "x32",
    ];
    const USAGE: [&str; 5] = ["Other", "Unknown", "Available", "In use", "Unavailable"];
    put(out, "Designation", s.string(4));
    put(out, "Type", s.u8(5).map(slot_type));
    put(out, "Data bus width", name_of(&WIDTH, 1, s.u8(6)));
    put(out, "Current usage", name_of(&USAGE, 1, s.u8(7)));
    if let (Some(segment), Some(bus), Some(devfn)) = (s.u16(0x0D), s.u8(0x0F), s.u8(0x10))
        && devfn != 0xFF
        && segment != 0xFFFF
    {
        put(out, "Address", Some(format!("{segment:04x}:{bus:02x}:{:02x}.{}", devfn >> 3, devfn & 7)));
    }
}

fn memory_array(s: &Structure<'_>, out: &mut String) {
    const LOCATION: [&str; 9] = [
        "Other",
        "Unknown",
        "System board",
        "ISA add-on card",
        "EISA add-on card",
        "PCI add-on card",
        "MCA add-on card",
        "PCMCIA add-on card",
        "Proprietary add-on card",
    ];
    const USE: [&str; 7] = [
        "Other",
        "Unknown",
        "System memory",
        "Video memory",
        "Flash memory",
        "Non-volatile RAM",
        "Cache memory",
    ];
    put(out, "Location", name_of(&LOCATION, 1, s.u8(4)));
    put(out, "Use", name_of(&USE, 1, s.u8(5)));
    // 0x80000000 in the KiB field means the capacity is in the 64-bit field, in bytes.
    let capacity = match s.u32(7) {
        Some(0x8000_0000) => s.u64(0x0F).map(|b| b / 1024),
        other => other.map(u64::from),
    };
    put(out, "Maximum capacity", capacity.map(|kib| format!("{} MiB", kib / 1024)));
    put(out, "Devices", s.u16(0x0D).map(|n| n.to_string()));
}

/// The size field of a memory device in KiB: `Some(0)` for an empty slot, None when unknown.
fn memory_size_kib(s: &Structure<'_>) -> Option<u64> {
    match s.u16(0x0C)? {
        0 => Some(0),
        0xFFFF => None,
        0x7FFF => s.u32(0x1C).map(|mib| u64::from(mib & 0x7FFF_FFFF) * 1024),
        v if v & 0x8000 != 0 => Some(u64::from(v & 0x7FFF)),
        v => Some(u64::from(v) * 1024),
    }
}

/// A speed word; 0xFFFF means the real value is the DWORD at `wide` (DSP0134 3.3).
fn speed(s: &Structure<'_>, off: usize, wide: usize) -> Option<String> {
    match s.u16(off)? {
        0 => Some("unknown".to_owned()),
        0xFFFF => s.u32(wide).map(|v| format!("{v} MT/s")),
        v => Some(format!("{v} MT/s")),
    }
}

const FORM: [&str; 16] = [
    "Other",
    "Unknown",
    "SIMM",
    "SIP",
    "Chip",
    "DIP",
    "ZIP",
    "Proprietary Card",
    "DIMM",
    "TSOP",
    "Row of chips",
    "RIMM",
    "SODIMM",
    "SRIMM",
    "FB-DIMM",
    "Die",
];

const MEMORY_TYPE: [&str; 36] = [
    "Other",
    "Unknown",
    "DRAM",
    "EDRAM",
    "VRAM",
    "SRAM",
    "RAM",
    "ROM",
    "Flash",
    "EEPROM",
    "FEPROM",
    "EPROM",
    "CDRAM",
    "3DRAM",
    "SDRAM",
    "SGRAM",
    "RDRAM",
    "DDR",
    "DDR2",
    "DDR2 FB-DIMM",
    "reserved",
    "reserved",
    "reserved",
    "DDR3",
    "FBD2",
    "DDR4",
    "LPDDR",
    "LPDDR2",
    "LPDDR3",
    "LPDDR4",
    "Logical non-volatile device",
    "HBM",
    "HBM2",
    "DDR5",
    "LPDDR5",
    "HBM3",
];

/// Writes a memory device and adds it to `installed`.
fn memory_device(s: &Structure<'_>, out: &mut String, installed: &mut Installed) {
    put(out, "Locator", s.string(0x10));
    put(out, "Bank", s.string(0x11));
    let size = memory_size_kib(s);
    if s.u16(0x0C).is_some() {
        let text = match size {
            Some(0) => "none".to_owned(),
            None => "unknown".to_owned(),
            Some(kib) if kib % 1024 == 0 => format!("{} MiB", kib / 1024),
            Some(kib) => format!("{kib} KiB"),
        };
        put(out, "Size", Some(text));
    }
    match size {
        Some(0) => return,
        None if s.u16(0x0C).is_some() => installed.unknown += 1,
        _ => {}
    }
    put(out, "Form factor", name_of(&FORM, 1, s.u8(0x0E)));
    put(out, "Type", name_of(&MEMORY_TYPE, 1, s.u8(0x12)));
    put(out, "Speed", speed(s, 0x15, 0x54));
    put(out, "Configured speed", speed(s, 0x20, 0x58));
    put(out, "Manufacturer", s.string(0x17));
    put(out, "Part number", s.string(0x1A));
    put(out, "Rank", s.u8(0x1B).map(|v| v & 0x0F).filter(|&r| r != 0).map(|r| r.to_string()));
    installed.kib += size.unwrap_or(0);
}

fn ipmi(s: &Structure<'_>, out: &mut String) {
    const INTERFACE: [&str; 5] = ["Unknown", "KCS", "SMIC", "BT", "SSIF"];
    put(out, "Interface type", name_of(&INTERFACE, 0, s.u8(4)));
    put(out, "Spec revision", s.u8(5).map(|v| format!("{}.{}", v >> 4, v & 0x0F)));
    // Bit 0 says whether the address is in I/O or memory space.
    put(
        out,
        "Base address",
        s.u64(8).map(|v| format!("0x{:X} ({})", v & !1, if v & 1 == 1 { "I/O" } else { "memory" })),
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "smbios_tests.rs"]
mod tests;
