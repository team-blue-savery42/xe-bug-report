// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/smbios.rs`.

use super::*;
use crate::bundle::source::ReadResult;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put as put_file, text_of};

/// A structure: header, the formatted bytes after it (padded to `len`), then the strings.
fn structure(kind: u8, handle: u16, len: usize, fields: &[(usize, &[u8])], strings: &[&str]) -> Vec<u8> {
    let mut data = vec![0u8; len];
    data[0] = kind;
    data[1] = u8::try_from(len).unwrap();
    data[2..4].copy_from_slice(&handle.to_le_bytes());
    for (off, bytes) in fields {
        data[*off..*off + bytes.len()].copy_from_slice(bytes);
    }
    for s in strings {
        data.extend_from_slice(s.as_bytes());
        data.push(0);
    }
    if strings.is_empty() {
        data.push(0);
    }
    data.push(0);
    data
}

fn end() -> Vec<u8> {
    structure(127, 0xFFFF, 4, &[], &[])
}

fn memory_device(size: u16, extended: u32, locator: u8) -> Vec<u8> {
    structure(
        17,
        0x40,
        0x28,
        &[
            (0x0C, &size.to_le_bytes()),
            (0x0E, &[9]),
            (0x10, &[locator]),
            (0x11, &[2]),
            (0x12, &[0x22]),
            (0x15, &4800u16.to_le_bytes()),
            (0x17, &[3]),
            (0x18, &[4]),
            (0x19, &[5]),
            (0x1A, &[6]),
            (0x1B, &[2]),
            (0x1C, &extended.to_le_bytes()),
            (0x20, &4400u16.to_le_bytes()),
        ],
        &["DIMM_A1", "BANK 0", "Acme", "SN-SECRET-123", "TAG-SECRET-9", "PN-7"],
    )
}

#[test]
fn a_memory_device_leaves_out_its_serial_number_and_asset_tag() {
    let mut table = memory_device(0x4000, 0, 1);
    table.extend(end());
    let text = decode(&table, Some("100 kB"));
    assert!(text.contains("  Locator: DIMM_A1\n"), "{text}");
    assert!(text.contains("  Size: 16384 MiB\n"), "{text}");
    assert!(text.contains("  Type: DDR5\n"), "{text}");
    assert!(text.contains("  Configured speed: 4400 MT/s\n"), "{text}");
    assert!(text.contains("  Part number: PN-7\n"), "{text}");
    assert!(text.contains("  Rank: 2\n"), "{text}");
    assert!(!text.contains("SECRET"), "{text}");
    assert!(text.ends_with("installed memory: 16384 MiB\nMemTotal: 100 kB\n"), "{text}");
}

#[test]
fn the_extended_size_and_the_kib_unit_are_read() {
    let mut table = memory_device(0x7FFF, 65536, 1);
    table.extend(memory_device(0x8000 | 512, 0, 1));
    table.extend(memory_device(0, 0, 1));
    table.extend(memory_device(0xFFFF, 0, 1));
    let text = decode(&table, None);
    assert!(text.contains("  Size: 65536 MiB\n"), "{text}");
    assert!(text.contains("  Size: 512 KiB\n"), "{text}");
    assert!(text.contains("  Size: none\n"), "{text}");
    assert!(text.contains("  Size: unknown\n"), "{text}");
    assert!(text.contains("installed memory: 65536 MiB (1 module of unknown size)\n"), "{text}");
    assert!(text.contains("MemTotal: (unavailable)\n"), "{text}");
}

#[test]
fn an_empty_slot_shows_only_where_it_is() {
    let table = memory_device(0, 0, 1);
    let text = decode(&table, None);
    assert!(text.contains("  Size: none\n"), "{text}");
    assert!(!text.contains("Part number"), "{text}");
}

#[test]
fn a_truncated_structure_ends_parsing_at_its_offset() {
    let first = structure(2, 1, 8, &[(4, &[1])], &["Board Co"]);
    let offset = first.len();
    let mut table = first;
    let second = memory_device(0x1000, 0, 1);
    table.extend(&second[..20]);
    let text = decode(&table, None);
    assert!(text.contains("  Manufacturer: Board Co\n"), "{text}");
    assert!(text.contains(&format!("parse stopped at offset {offset}\n")), "{text}");
    assert!(text.contains("installed memory: 0 MiB\n"), "{text}");
}

#[test]
fn a_length_below_the_header_ends_parsing() {
    let text = decode(&[1, 2, 0, 0, 0, 0], None);
    assert!(text.contains("parse stopped at offset 0\n"), "{text}");
}

#[test]
fn a_missing_string_index_is_none_not_a_panic() {
    // Index 0 and an index past the string set.
    let table = structure(1, 1, 0x1B, &[(4, &[0]), (5, &[9]), (6, &[1])], &["v1"]);
    let text = decode(&table, None);
    assert!(text.contains("  Manufacturer: (none)\n"), "{text}");
    assert!(text.contains("  Product: (none)\n"), "{text}");
    assert!(text.contains("  Version: v1\n"), "{text}");
}

#[test]
fn the_system_structure_never_shows_the_serial_or_uuid() {
    let table = structure(
        1,
        1,
        0x1B,
        &[(4, &[1]), (5, &[2]), (7, &[3]), (8, &[0xAB; 16])],
        &["Acme", "Server 1", "SERIAL-XYZ"],
    );
    let text = decode(&table, None);
    assert!(text.contains("  Product: Server 1\n"), "{text}");
    assert!(!text.contains("SERIAL-XYZ"), "{text}");
    assert!(!text.to_lowercase().contains("abab"), "{text}");
}

#[test]
fn type_127_stops_the_table() {
    let mut table = end();
    table.extend(structure(2, 1, 8, &[(4, &[1])], &["After"]));
    let text = decode(&table, None);
    assert!(!text.contains("After"), "{text}");
    assert!(!text.contains("parse stopped"), "{text}");
}

#[test]
fn a_slot_gets_a_pci_address() {
    let table = structure(
        9,
        0x30,
        0x11,
        &[
            (4, &[1]),
            (5, &[0xB1 + 5]),
            (6, &[0x0D]),
            (7, &[4]),
            (0x0D, &[0, 0]),
            (0x0F, &[0x3B]),
            (0x10, &[0x08]),
        ],
        &["PCIe Slot 4"],
    );
    let text = decode(&table, None);
    assert!(text.contains("  Designation: PCIe Slot 4\n"), "{text}");
    assert!(text.contains("  Type: PCI Express Gen 3 x16\n"), "{text}");
    assert!(text.contains("  Data bus width: x16\n"), "{text}");
    assert!(text.contains("  Current usage: In use\n"), "{text}");
    assert!(text.contains("  Address: 0000:3b:01.0\n"), "{text}");
}

#[test]
fn an_unassigned_slot_has_no_address() {
    let table = structure(9, 1, 0x11, &[(0x0D, &[0xFF, 0xFF]), (0x0F, &[0xFF]), (0x10, &[0xFF])], &[]);
    assert!(!decode(&table, None).contains("Address"));
}

#[test]
fn other_structures_are_decoded_or_named() {
    let mut table = structure(38, 1, 0x12, &[(4, &[1]), (5, &[0x20]), (8, &0xCA3u64.to_le_bytes())], &[]);
    table.extend(structure(
        16,
        2,
        0x17,
        &[(4, &[3]), (5, &[3]), (7, &0x0400_0000u32.to_le_bytes()), (0x0D, &[8, 0])],
        &[],
    ));
    table.extend(structure(5, 3, 6, &[], &[]));
    table.extend(structure(3, 4, 9, &[(4, &[1]), (5, &[0x17])], &["Acme"]));
    let text = decode(&table, None);
    assert!(text.contains("  Interface type: KCS\n"), "{text}");
    assert!(text.contains("  Spec revision: 2.0\n"), "{text}");
    assert!(text.contains("  Base address: 0xCA2 (I/O)\n"), "{text}");
    assert!(text.contains("  Maximum capacity: 65536 MiB\n"), "{text}");
    assert!(text.contains("  Devices: 8\n"), "{text}");
    assert!(text.contains("type 5 (6 bytes), not decoded\n"), "{text}");
    assert!(text.contains("  Type: Rack Mount Chassis\n"), "{text}");
}

#[test]
fn the_file_reads_the_table_and_meminfo() {
    let dir = PrivateTempDir::create("smbios").unwrap();
    let mut table = memory_device(0x2000, 0, 1);
    table.extend(end());
    put_file(dir.path(), "DMI", table);
    put_file(dir.path(), "meminfo", "MemTotal:       8000 kB\nMemFree: 1 kB\n");
    let reader = FsReader::default();
    let out = smbios_from(&reader, "system/smbios.txt", &dir.path().join("DMI"), &dir.path().join("meminfo"));
    assert_eq!(out.status, Status::Collected);
    assert!(text_of(&out.data).ends_with("installed memory: 8192 MiB\nMemTotal: 8000 kB\n"));

    let gone =
        smbios_from(&reader, "system/smbios.txt", &dir.path().join("none"), &dir.path().join("meminfo"));
    assert_eq!(gone.status, Status::Skipped);
}

/// A reader that answers every read with one canned result.
struct Canned(ReadResult);

impl Reader for Canned {
    fn read(&self, _path: &Path, _max: Bytes, _keep: Keep) -> ReadResult {
        self.0.clone()
    }
}

fn canned(outcome: ReadOutcome, data: Vec<u8>, truncated: bool, error: &str) -> Produced {
    let reader = Canned(ReadResult { outcome, data, truncated, error: error.to_owned(), os_error: None });
    smbios_from(&reader, "system/smbios.txt", Path::new("/x/DMI"), Path::new("/x/meminfo"))
}

#[test]
fn the_read_outcomes_map_to_statuses() {
    let denied = canned(ReadOutcome::Denied, Vec::new(), false, "");
    assert_eq!((denied.status, denied.reason.as_str()), (Status::Skipped, "needs root"));
    let failed = canned(ReadOutcome::Failed, Vec::new(), false, "boom");
    assert_eq!((failed.status, failed.reason.as_str()), (Status::Failed, "boom"));
    let mut table = end();
    table.extend(structure(2, 1, 8, &[(4, &[1])], &["x"]));
    let cut = canned(ReadOutcome::Read, end(), true, "");
    assert_eq!(cut.status, Status::Collected);
    assert!(text_of(&cut.data).contains("table larger than the read cap, cut\n"));
}

#[test]
fn extended_speeds_use_their_own_dwords() {
    let mut table = structure(
        17,
        1,
        0x5C,
        &[
            (0x0C, &0x1000u16.to_le_bytes()),
            (0x15, &[0xFF, 0xFF]),
            (0x20, &[0xFF, 0xFF]),
            (0x54, &9600u32.to_le_bytes()),
            (0x58, &8800u32.to_le_bytes()),
        ],
        &[],
    );
    table.extend(end());
    let text = decode(&table, None);
    assert!(text.contains("  Speed: 9600 MT/s\n"), "{text}");
    assert!(text.contains("  Configured speed: 8800 MT/s\n"), "{text}");
}

#[test]
fn processor_counts_use_the_wide_fields_when_the_byte_saturates() {
    let table = structure(
        4,
        1,
        0x30,
        &[
            (0x14, &4000u16.to_le_bytes()),
            (0x16, &2500u16.to_le_bytes()),
            (0x23, &[0xFF]),
            (0x25, &[0xFF]),
            (0x2A, &300u16.to_le_bytes()),
            (0x2E, &600u16.to_le_bytes()),
        ],
        &[],
    );
    let text = decode(&table, None);
    assert!(text.contains("  Cores: 300\n"), "{text}");
    assert!(text.contains("  Threads: 600\n"), "{text}");
    assert!(text.contains("  Max speed: 4000 MHz\n"), "{text}");
    let plain = structure(4, 1, 0x30, &[(0x23, &[8]), (0x25, &[16])], &[]);
    let text = decode(&plain, None);
    assert!(text.contains("  Cores: 8\n") && text.contains("  Threads: 16\n"), "{text}");
    let zero = structure(4, 1, 0x30, &[], &[]);
    let text = decode(&zero, None);
    assert!(text.contains("  Cores: unknown\n") && text.contains("  Threads: unknown\n"), "{text}");
}

#[test]
fn bios_revisions_are_left_out_when_0xff() {
    let table = structure(0, 1, 0x18, &[(0x14, &[5, 7]), (0x16, &[0xFF, 0xFF])], &[]);
    let text = decode(&table, None);
    assert!(text.contains("  BIOS revision: 5.7\n"), "{text}");
    assert!(!text.contains("Firmware revision"), "{text}");
}

#[test]
fn slot_types_and_widths_beyond_gen3_x16() {
    for (code, name) in [
        (0xBE + 3, "PCI Express Gen 5 x4"),
        (0xB8, "PCI Express Gen 4"),
        (0xA6, "PCI Express x1"),
        (0x15, "M.2 Socket 1-SD (Mechanical Key E)"),
        (0x16, "M.2 Socket 2 (Mechanical Key B)"),
        (0x14, "M.2 Socket 1-DP (Mechanical Key A)"),
        (0x28, "OCP NIC prior to 3.0"),
        (0x30, "CXL Flexbus 1.0"),
        (0xC6, "EDSFF E3.S, E3.L"),
        (0x6D, "0x6D"),
    ] {
        let table = structure(9, 1, 0x11, &[(5, &[code]), (6, &[0x0E])], &[]);
        let text = decode(&table, None);
        assert!(text.contains(&format!("  Type: {name}\n")), "{text}");
        assert!(text.contains("  Data bus width: x32\n"), "{text}");
    }
}

#[test]
fn a_slot_with_devfn_0xff_has_no_address() {
    let table = structure(9, 1, 0x11, &[(0x0D, &[0, 0]), (0x0F, &[0]), (0x10, &[0xFF])], &[]);
    assert!(!decode(&table, None).contains("Address"));
}

#[test]
fn the_chassis_lock_bit_is_not_part_of_the_type() {
    let table = structure(3, 1, 9, &[(5, &[0x80 | 0x17])], &[]);
    assert!(decode(&table, None).contains("  Type: Rack Mount Chassis\n"));
    let unknown = structure(3, 1, 9, &[(5, &[0x7E])], &[]);
    assert!(decode(&unknown, None).contains("  Type: 0x7E\n"));
}

#[test]
fn a_memory_array_capacity_can_be_in_the_64_bit_field() {
    let table = structure(
        16,
        1,
        0x17,
        &[(4, &[3]), (5, &[0x40]), (7, &0x8000_0000u32.to_le_bytes()), (0x0F, &(6u64 << 40).to_le_bytes())],
        &[],
    );
    let text = decode(&table, None);
    assert!(text.contains("  Maximum capacity: 6291456 MiB\n"), "{text}");
    assert!(text.contains("  Use: 0x40\n"), "{text}");
}

#[test]
fn unknown_codes_fall_back_to_hex() {
    let table = structure(17, 1, 0x28, &[(0x0C, &[0, 1]), (0x0E, &[0x77]), (0x12, &[0x99])], &[]);
    let text = decode(&table, None);
    assert!(text.contains("  Form factor: 0x77\n"), "{text}");
    assert!(text.contains("  Type: 0x99\n"), "{text}");
}

#[test]
fn board_chassis_and_processor_serials_and_asset_tags_never_appear() {
    let mut table =
        structure(2, 1, 0x0F, &[(4, &[1]), (7, &[2]), (8, &[3])], &["Acme", "BOARD-SERIAL", "BOARD-ASSET"]);
    table.extend(structure(
        3,
        2,
        0x15,
        &[(4, &[1]), (5, &[0x17]), (7, &[2]), (8, &[3])],
        &["Acme", "CHASSIS-SERIAL", "CHASSIS-ASSET"],
    ));
    table.extend(structure(
        4,
        3,
        0x30,
        &[(4, &[1]), (0x20, &[2]), (0x21, &[3]), (0x22, &[4])],
        &["CPU0", "CPU-SERIAL", "CPU-ASSET", "CPU-PART"],
    ));
    let text = decode(&table, None);
    assert!(text.contains("  Socket: CPU0\n") && text.contains("  Manufacturer: Acme\n"), "{text}");
    for secret in ["SERIAL", "ASSET", "CPU-PART"] {
        assert!(!text.contains(secret), "{text}");
    }
}
