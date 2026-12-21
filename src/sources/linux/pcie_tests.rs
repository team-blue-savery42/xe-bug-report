// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/pcie.rs`.

use super::*;
use crate::bundle::source::Status;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put, text_of};

const OS_PATH: &str = "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:03:00.0";
/// The GPU behind a switch: downstream port 02:01.0 and upstream port 01:00.0 of the same switch.
const OS_PATH_SWITCH: &str = "/sys/devices/pci0000:00/0000:00:01.0/0000:01:00.0/0000:02:01.0/0000:03:00.0";

fn gpu() -> PciAddress {
    PciAddress::parse("0000:03:00.0").unwrap()
}

/// A sysfs-like tree: the GPU, the two ports of a switch and the root port.
fn tree() -> PrivateTempDir {
    let dir = PrivateTempDir::create("pcie").unwrap();
    let root = dir.path();
    for (dev, speed, width, max_speed, max_width) in [
        ("0000:03:00.0", "2.5 GT/s PCIe", "1", "2.5 GT/s PCIe", "1"),
        ("0000:02:01.0", "2.5 GT/s PCIe", "1", "16.0 GT/s PCIe", "8"),
        ("0000:01:00.0", "16.0 GT/s PCIe", "8", "16.0 GT/s PCIe", "8"),
        ("0000:00:01.0", "16.0 GT/s PCIe", "8", "32.0 GT/s PCIe", "16"),
    ] {
        put(root, &format!("{dev}/vendor"), "0x8086\n");
        put(root, &format!("{dev}/current_link_speed"), format!("{speed}\n"));
        put(root, &format!("{dev}/current_link_width"), format!("{width}\n"));
        put(root, &format!("{dev}/max_link_speed"), format!("{max_speed}\n"));
        put(root, &format!("{dev}/max_link_width"), format!("{max_width}\n"));
        put(root, &format!("{dev}/power_state"), "D0\n");
        put(root, &format!("{dev}/d3cold_allowed"), "1\n");
        put(root, &format!("{dev}/power/runtime_status"), "suspended\n");
    }
    put(root, "0000:01:00.0/aer_dev_correctable", "RxErr 0\nBadTLP 3\nBadDLLP 0\nTOTAL_ERR_COR 3\n");
    put(root, "0000:00:01.0/aer_rootport_total_err_cor", "0\n");
    put(root, "0000:00:01.0/link/l1_aspm", "1\n");
    put(root, "0000:03:00.0/power/runtime_usage", "0\n");
    dir
}

#[test]
fn the_power_snapshot_comes_first_and_lists_the_bridges() {
    let dir = tree();
    let reader = FsReader::default();
    let out = power_state_snapshot(&reader, dir.path(), &gpu(), OS_PATH, "devices/x/power.txt");
    assert_eq!(out.len(), 1);
    let text = text_of(&out[0].data);
    assert!(text.starts_with("# Read before any other attribute"), "{text}");
    assert!(text.contains("  power/runtime_status: suspended\n"));
    assert!(text.contains("  power/runtime_usage: 0\n"));
    assert!(text.contains("  power/runtime_enabled: (absent)\n"));
    assert!(text.contains("0000:01:00.0: power_state: D0, runtime_status: suspended\n"));
    assert!(text.contains("0000:00:01.0: power_state: D0, runtime_status: suspended\n"));
    // Only power attributes are read, none of the attributes that wake the device.
    let asked = reader.asked.lock().unwrap();
    assert!(asked.len() >= POWER_ATTRIBUTES.len());
    for path in asked.iter() {
        let leaf = path.rsplit("0000:").next().unwrap_or(path);
        assert!(
            ["power_state", "d3cold_allowed", "power/runtime", "power/control", "power/autosuspend"]
                .iter()
                .any(|name| leaf.contains(name)),
            "{path}"
        );
    }
}

#[test]
fn the_link_chain_compares_each_link_with_the_lower_of_its_two_ports() {
    let dir = tree();
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH_SWITCH, "pci/x/link-chain.txt");
    let text = text_of(&out[0].data);
    assert!(
        text.starts_with("0000:03:00.0 (GPU)\n  link: current 2.5 GT/s PCIe x1, max 2.5 GT/s PCIe x1\n"),
        "{text}"
    );
    assert!(text.contains("0000:02:01.0 (upstream bridge 1)\n"));
    assert!(text.contains("0000:01:00.0 (upstream bridge 2)\n"));
    assert!(text.contains("0000:00:01.0 (root port)\n"));
    // The switch's downstream port can do Gen4 x8 but the GPU at its other end cannot.
    assert!(
        text.contains(
            "link: current 2.5 GT/s PCIe x1, max 2.5 GT/s PCIe x1 (limited by the port at the other end)\n"
        ),
        "{text}"
    );
    // The root port is Gen5 x16 but the switch's upstream port at the other end of its link is Gen4 x8:
    // a trained 16 GT/s x8 is the best this link can do and is not marked.
    assert!(
        text.contains(
            "link: current 16.0 GT/s PCIe x8, max 16.0 GT/s PCIe x8 (limited by the port at the other end)\n"
        ),
        "{text}"
    );
    assert!(!text.contains("below the maximum"), "{text}");
    assert!(text.contains("  aer_dev_correctable: RxErr 0; BadTLP 3; BadDLLP 0; TOTAL_ERR_COR 3\n"));
    assert!(text.contains("  aer_rootport_total_err_cor: 0\n"));
    assert!(text.contains("  link/l1_aspm: 1\n"));
    // An attribute the device lacks is left out, not reported as absent.
    assert!(!text.contains("(absent)"), "{text}");
    assert_eq!(text.matches("(GPU)").count(), 1);
}

#[test]
fn a_link_that_trained_below_what_both_ports_can_do_is_marked() {
    let dir = tree();
    put(dir.path(), "0000:01:00.0/current_link_speed", "8.0 GT/s PCIe\n");
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH_SWITCH, "x");
    let text = text_of(&out[0].data);
    assert!(
        text.contains("link: current 8.0 GT/s PCIe x8, max 16.0 GT/s PCIe x8 (below the maximum)\n"),
        "{text}"
    );
}

#[test]
fn a_chain_of_odd_length_says_the_partner_is_unknown() {
    let dir = tree();
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH, "x");
    let text = text_of(&out[0].data);
    assert!(
        text.contains(
            "link: current 16.0 GT/s PCIe x8, max 32.0 GT/s PCIe x16 (partner unknown) (below the maximum)\n"
        ),
        "{text}"
    );
}

#[test]
fn link_summaries_compare_speed_and_width() {
    let gen3 = "8.0 GT/s PCIe";
    assert_eq!(
        link_summary(gen3, "16", gen3, "16", Some((gen3, "16"))).unwrap(),
        "current 8.0 GT/s PCIe x16, max 8.0 GT/s PCIe x16"
    );
    assert!(
        link_summary(gen3, "8", gen3, "16", Some((gen3, "16"))).unwrap().ends_with("(below the maximum)")
    );
    assert!(
        link_summary("2.5 GT/s PCIe", "16", gen3, "16", Some((gen3, "16")))
            .unwrap()
            .ends_with("(below the maximum)")
    );
    // The partner's lower maximum is the limit.
    assert_eq!(
        link_summary(gen3, "4", "16.0 GT/s PCIe", "16", Some((gen3, "4"))).unwrap(),
        "current 8.0 GT/s PCIe x4, max 8.0 GT/s PCIe x4 (limited by the port at the other end)"
    );
    assert!(link_summary(gen3, "16", gen3, "16", None).unwrap().contains("(partner unknown)"));
    assert_eq!(link_summary("", "1", "2.5 GT/s PCIe", "1", None), None);
    assert_eq!(link_summary("Unknown speed", "1", "2.5 GT/s PCIe", "1", None), None);
    assert_eq!(parse_link_speed("16.0 GT/s PCIe"), Some(16.0));
}

#[test]
fn sizes_are_written_in_the_largest_exact_unit() {
    assert_eq!(format_size(16 << 30), "16 GiB");
    assert_eq!(format_size(256 << 20), "256 MiB");
    assert_eq!(format_size(3 << 10), "3 KiB");
    assert_eq!(format_size(1000), "1000 B");
    assert_eq!(format_size(0), "0 B");
    assert_eq!(resize_sizes(0x7f00), ["256 MiB", "512 MiB", "1 GiB", "2 GiB", "4 GiB", "8 GiB", "16 GiB"]);
    assert!(resize_sizes(0).is_empty());
}

#[test]
fn resource_lines_decode_to_bars() {
    let bar0 = decode_resource_line(0, "0x0000000081000000 0x0000000081ffffff 0x0000000000140204").unwrap();
    assert_eq!(bar0, "BAR0: 0x81000000-0x81ffffff, 16 MiB, mem, 64-bit");
    let bar2 = decode_resource_line(2, "0x0000004000000000 0x00000043ffffffff 0x000000000014220c").unwrap();
    assert_eq!(bar2, "BAR2: 0x4000000000-0x43ffffffff, 16 GiB, mem, 64-bit, prefetchable");
    let rom = decode_resource_line(6, "0x0000000082000000 0x00000000821fffff 0x0000000000046200").unwrap();
    assert!(rom.starts_with("ROM: ") && rom.contains("2 MiB"), "{rom}");
    assert_eq!(decode_resource_line(1, "0x0000000000000000 0x0000000000000000 0x0000000000000000"), None);
    assert_eq!(decode_resource_line(1, "garbage"), None);
    // A range that ends before it starts is not a BAR.
    assert_eq!(decode_resource_line(1, "0x0000000000100000 0x0000000000000001 0x0000000000000200"), None);
}

#[test]
fn the_bar_layout_lists_assigned_bars_and_resize_masks() {
    let dir = tree();
    put(
        dir.path(),
        "0000:03:00.0/resource",
        "0x0000000081000000 0x0000000081ffffff 0x0000000000140204\n\
         0x0000000000000000 0x0000000000000000 0x0000000000000000\n\
         0x0000004000000000 0x00000043ffffffff 0x000000000014220c\n",
    );
    put(dir.path(), "0000:03:00.0/resource2_resize", "0000000000007f00\n");
    let out = bar_layout(&FsReader::default(), dir.path(), &gpu(), "devices/x/bars.txt");
    let text = text_of(&out[0].data);
    assert!(text.contains("BAR0: 0x81000000-0x81ffffff, 16 MiB"));
    assert!(text.contains("BAR2: 0x4000000000-0x43ffffffff, 16 GiB"));
    assert!(
        text.contains(
            "BAR2 sizes the device accepts: 256 MiB, 512 MiB, 1 GiB, 2 GiB, 4 GiB, 8 GiB, 16 GiB\n"
        )
    );
    assert!(!text.contains("BAR1"));

    let none = bar_layout(&FsReader::default(), dir.path(), &PciAddress::parse("0000:09:00.0").unwrap(), "x");
    assert_eq!(text_of(&none[0].data), "resource: (unavailable)\n");
}

#[test]
fn the_iommu_state_names_the_group_type_and_members() {
    let dir = tree();
    let groups = PrivateTempDir::create("groups").unwrap();
    put(groups.path(), "18/type", "DMA-FQ\n");
    put(groups.path(), "18/devices/0000:03:00.0", "");
    put(groups.path(), "18/reserved_regions", "0x00000000fee00000 0x00000000feefffff msi\n");
    std::os::unix::fs::symlink(groups.path().join("18"), dir.path().join("0000:03:00.0/iommu_group"))
        .unwrap();
    let out = iommu_state(&FsReader::default(), dir.path(), groups.path(), &gpu(), "devices/x/iommu.txt");
    let text = text_of(&out[0].data);
    assert!(text.starts_with("group: 18\ntype: DMA-FQ\nmembers: 0000:03:00.0\n"), "{text}");
    assert!(text.contains("reserved_regions:\n  0x00000000fee00000 0x00000000feefffff msi\n"));
    assert!(text.contains("pcie_aspm policy: "));

    let without = iommu_state(
        &FsReader::default(),
        dir.path(),
        groups.path(),
        &PciAddress::parse("0000:01:00.0").unwrap(),
        "x",
    );
    assert!(text_of(&without[0].data).starts_with("group: (none: the device is not behind an IOMMU)\n"));
}

/// A configuration space of `len` bytes with extended capabilities `(id, offset, next)` and the
/// ACS registers `(cap, ctl)` after the header of the one with id 0x000d.
fn config(len: usize, caps: &[(u16, usize, usize)], acs: (u16, u16)) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    for &(id, at, next) in caps {
        let header = u32::from(id) | 1 << 16 | (next as u32) << 20;
        bytes[at..at + 4].copy_from_slice(&header.to_le_bytes());
        if id == ACS_CAPABILITY {
            bytes[at + 4..at + 6].copy_from_slice(&acs.0.to_le_bytes());
            bytes[at + 6..at + 8].copy_from_slice(&acs.1.to_le_bytes());
        }
    }
    bytes
}

#[test]
fn acs_is_found_behind_other_extended_capabilities() {
    let bytes = config(4096, &[(0x0001, 0x100, 0x140), (0x000d, 0x140, 0)], (0x5f, 0x25));
    assert_eq!(acs_state(&bytes), Acs::Present { cap: 0x5f, ctl: 0x25 });
    assert_eq!(acs_line(acs_state(&bytes)), "ACS: cap SV TB RR CR UF DT, ctl SV RR EC");
}

#[test]
fn a_device_without_acs_or_with_a_capability_loop_ends_the_walk() {
    let none = config(4096, &[(0x0001, 0x100, 0x140), (0x0003, 0x140, 0)], (0, 0));
    assert_eq!(acs_state(&none), Acs::Absent);
    let looped = config(4096, &[(0x0001, 0x100, 0x140), (0x0003, 0x140, 0x100)], (0, 0));
    assert_eq!(acs_state(&looped), Acs::Absent);
    assert_eq!(acs_state(&[0u8; 4096]), Acs::Absent);
    // A pointer into the legacy space or off the end of the buffer also stops.
    let wild = config(4096, &[(0x0001, 0x100, 0x040)], (0, 0));
    assert_eq!(acs_state(&wild), Acs::Absent);
}

#[test]
fn a_config_read_that_stops_early_needs_root_and_a_conventional_one_has_no_extended_space() {
    assert_eq!(acs_state(&[0u8; 64]), Acs::NeedsRoot);
    assert_eq!(acs_state(&[0u8; 128]), Acs::NeedsRoot);
    assert_eq!(acs_state(&[0u8; 256]), Acs::NoExtended);
    assert_eq!(acs_line(Acs::NoExtended), "ACS: not present (no extended space)");
    // A capability whose registers are cut off by the end of the buffer is absent, not a panic.
    let mut cut = config(0x108, &[(0x000d, 0x100, 0)], (1, 1));
    cut.truncate(0x106);
    assert_eq!(acs_state(&cut), Acs::Absent);
}

#[test]
fn an_all_ones_extended_space_is_unreadable_and_all_zeros_is_absent() {
    assert_eq!(acs_state(&[0xff; 4096]), Acs::Unreadable("extended space reads all ones"));
    assert_eq!(acs_line(acs_state(&[0xff; 4096])), "ACS: unreadable (extended space reads all ones)");
    assert_eq!(acs_state(&[0u8; 4096]), Acs::Absent);
}

/// Writes a config file with the ACS control bits `ctl` for each of `devs`.
fn put_acs(dir: &Path, devs: &[&str], ctl: u16) {
    for dev in devs {
        put(dir, &format!("{dev}/config"), config(4096, &[(0x000d, 0x100, 0)], (0x7f, ctl)));
    }
}

const ALL: [&str; 4] = ["0000:03:00.0", "0000:02:01.0", "0000:01:00.0", "0000:00:01.0"];

fn summary_of(dir: &Path) -> (Produced, String) {
    let out = link_chain(&FsReader::default(), dir, &gpu(), OS_PATH_SWITCH, "x").remove(0);
    let last = text_of(&out.data).lines().last().unwrap_or_default().to_owned();
    (out, last)
}

#[test]
fn egress_control_or_forwarding_alone_is_not_a_redirect() {
    for ctl in [0x20, 0x10] {
        let dir = tree();
        put_acs(dir.path(), &ALL, ctl);
        let (out, last) = summary_of(dir.path());
        assert_eq!(last, "p2p: no ACS redirect between the GPU and the root port");
        assert_eq!(out.status, Status::Collected);
        if ctl == 0x20 {
            assert!(text_of(&out.data).contains("ctl EC\n"));
        }
    }
}

#[test]
fn a_hop_with_a_missing_config_file_is_unknown_not_clear() {
    let dir = tree();
    put_acs(dir.path(), &ALL[1..], 0);
    let (out, last) = summary_of(dir.path());
    assert_eq!(last, "p2p: unknown on 0000:03:00.0 (unreadable)");
    assert!(text_of(&out.data).contains("  ACS: unreadable (no config file)\n"));
    // Nothing needs root, so the row is not truncated.
    assert_eq!(out.status, Status::Collected);
}

#[test]
fn a_denied_read_is_unknown_and_truncates() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tree();
    put_acs(dir.path(), &ALL, 0);
    let path = dir.path().join("0000:01:00.0/config");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway; the denial is only observable as an ordinary user.
    if std::fs::read(&path).is_err() {
        let (out, last) = summary_of(dir.path());
        assert_eq!(last, "p2p: unknown on 0000:01:00.0 (needs root)");
        assert_eq!(out.status, Status::Truncated);
    }
}

#[test]
fn a_256_byte_read_is_not_truncated() {
    let dir = tree();
    put_acs(dir.path(), &ALL[1..], 0);
    put(dir.path(), "0000:03:00.0/config", vec![0u8; 256]);
    let (out, last) = summary_of(dir.path());
    assert!(text_of(&out.data).contains("  ACS: not present (no extended space)\n"));
    assert_eq!(last, "p2p: no ACS redirect between the GPU and the root port");
    assert_eq!(out.status, Status::Collected);
}

#[test]
fn a_mixed_chain_keeps_both_facts() {
    let dir = tree();
    put_acs(dir.path(), &ALL[..3], 0);
    put_acs(dir.path(), &ALL[1..2], 0x04);
    put(dir.path(), "0000:00:01.0/config", vec![0u8; 64]);
    let (out, last) = summary_of(dir.path());
    assert_eq!(last, "p2p: ACS redirect enabled on 0000:02:01.0; unknown on 0000:00:01.0 (needs root)");
    assert_eq!(out.status, Status::Truncated);
    assert_eq!(out.reason, "needs root or CAP_SYS_ADMIN");
}

#[test]
fn an_all_ones_hop_is_unknown_in_the_summary() {
    let dir = tree();
    put_acs(dir.path(), &ALL[1..], 0);
    put(dir.path(), "0000:03:00.0/config", vec![0xffu8; 4096]);
    let (out, last) = summary_of(dir.path());
    assert_eq!(last, "p2p: unknown on 0000:03:00.0 (unreadable)");
    assert_eq!(out.status, Status::Collected);
}

#[test]
fn the_link_chain_names_the_hops_that_redirect_peer_traffic() {
    let dir = tree();
    let plain = config(4096, &[(0x0001, 0x100, 0)], (0, 0));
    let acs_off = config(4096, &[(0x000d, 0x100, 0)], (0x5f, 0x00));
    let acs_on = config(4096, &[(0x000d, 0x100, 0)], (0x5f, 0x1d));
    put(dir.path(), "0000:03:00.0/config", plain);
    put(dir.path(), "0000:02:01.0/config", acs_on);
    put(dir.path(), "0000:01:00.0/config", acs_off.clone());
    put(dir.path(), "0000:00:01.0/config", acs_off);
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH_SWITCH, "x");
    let text = text_of(&out[0].data);
    assert_eq!(out[0].status, Status::Collected);
    assert!(text.contains("  ACS: not present\n"), "{text}");
    assert!(text.contains("  ACS: cap SV TB RR CR UF DT, ctl SV RR CR UF\n"), "{text}");
    assert!(text.contains("  ACS: cap SV TB RR CR UF DT, ctl none\n"), "{text}");
    assert!(text.ends_with("p2p: ACS redirect enabled on 0000:02:01.0\n"), "{text}");
}

#[test]
fn the_link_chain_without_redirect_says_so() {
    let dir = tree();
    for dev in ["0000:03:00.0", "0000:02:01.0", "0000:01:00.0", "0000:00:01.0"] {
        put(dir.path(), &format!("{dev}/config"), config(4096, &[(0x0001, 0x100, 0)], (0, 0)));
    }
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH_SWITCH, "x");
    let text = text_of(&out[0].data);
    assert!(text.ends_with("p2p: no ACS redirect between the GPU and the root port\n"), "{text}");
}

#[test]
fn the_link_chain_is_truncated_when_the_extended_space_is_unreadable() {
    let dir = tree();
    put(dir.path(), "0000:03:00.0/config", vec![0u8; 64]);
    let out = link_chain(&FsReader::default(), dir.path(), &gpu(), OS_PATH_SWITCH, "x");
    let text = text_of(&out[0].data);
    assert_eq!(out[0].status, Status::Truncated);
    assert_eq!(out[0].reason, "needs root or CAP_SYS_ADMIN");
    assert!(text.contains("  ACS: needs root\n"), "{text}");
    assert!(text.contains("p2p: unknown on 0000:03:00.0 (needs root), "), "{text}");
    // The link lines are still there.
    assert!(text.contains("0000:00:01.0 (root port)\n"));
}

#[test]
fn an_unprivileged_link_chain_is_truncated_with_the_sys_admin_gate() {
    use crate::bundle::source::{Gate, Profile, Source};
    let dir = PrivateTempDir::create("chain").unwrap();
    let root = dir.path().to_owned();
    std::fs::create_dir_all(root.join("0000:03:00.0")).unwrap();
    std::fs::write(root.join("0000:03:00.0/current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
    // What sysfs hands a reader without CAP_SYS_ADMIN: the first 64 bytes.
    std::fs::write(root.join("0000:03:00.0/config"), [0u8; 64]).unwrap();
    let os_path = "/sys/devices/pci0000:00/0000:00:01.0/0000:03:00.0";
    let rel = "pci/x/link-chain.txt";
    let produce = move |reader: &dyn Reader| link_chain(reader, &root, &gpu(), os_path, rel);
    let source = Source::builtin(rel, Box::new(produce), Profile::Minimal, "test").gate(Gate::SysAdmin);
    let mut text = String::new();
    let mut sink = |name: &str, data: &[u8]| {
        if name == rel {
            text = String::from_utf8_lossy(data).into_owned();
        }
        Ok(())
    };
    let artifacts =
        crate::bundle::collect::collect(vec![source].into(), &Default::default(), &mut sink, &mut || Ok(()))
            .unwrap();
    assert_eq!(artifacts[0].status, Status::Truncated);
    assert_eq!(artifacts[0].gate, Gate::SysAdmin);
    assert!(text.contains("ACS: needs root"), "{text}");
}
