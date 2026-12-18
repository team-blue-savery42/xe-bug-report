// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/numa.rs`.

use std::os::unix::fs::symlink;

use super::*;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put, text_of};

fn numa_fixture(root: &Path) {
    put(root, "node/node0/cpulist", "0-7\n");
    put(root, "node/node0/distance", "10 21\n");
    put(
        root,
        "node/node0/meminfo",
        "Node 0 MemTotal:       32768 kB\nNode 0 MemFree:         1024 kB\nNode 0 MemUsed:        31744 kB\n",
    );
    put(root, "node/node0/hugepages/hugepages-2048kB/nr_hugepages", "16\n");
    put(root, "node/node0/hugepages/hugepages-2048kB/free_hugepages", "4\n");
    put(root, "node/node0/hugepages/hugepages-2048kB/surplus_hugepages", "0\n");
    put(root, "node/node1/cpulist", "8-15\n");
    put(root, "node/possible", "0-1\n");
    put(root, "mm/hugepages/hugepages-1048576kB/nr_hugepages", "2\n");
    put(root, "mm/hugepages/hugepages-1048576kB/free_hugepages", "2\n");
    put(root, "mm/hugepages/hugepages-1048576kB/resv_hugepages", "0\n");
    put(root, "mm/transparent_hugepage/enabled", "always [madvise] never\n");
    put(root, "mm/transparent_hugepage/defrag", "madvise\n");
    put(root, "numa_balancing", "1\n");
    put(root, "gpu/numa_node", "1\n");
    put(root, "gpu/local_cpulist", "8-15\n");
}

#[test]
fn the_numa_report_lists_nodes_huge_pages_and_the_gpu_placement() {
    let dir = PrivateTempDir::create("numa").unwrap();
    numa_fixture(dir.path());
    let roots = NumaRoots {
        nodes: &dir.path().join("node"),
        mm: &dir.path().join("mm"),
        balancing: &dir.path().join("numa_balancing"),
    };
    let gpus = [GpuPlace { dir_name: "0000-03-00.0".to_owned(), os_path: dir.path().join("gpu") }];
    let out = numa_report(&FsReader::default(), &roots, &gpus, "system/numa.txt");
    let text = text_of(&out[0].data);
    assert!(
        text.contains(
            "node0:\n  cpulist: 0-7\n  distance: 10 21\n  MemTotal: 32768 kB\n  MemFree: 1024 kB\n"
        ),
        "{text}"
    );
    assert!(!text.contains("MemUsed"), "{text}");
    assert!(text.contains("    hugepages-2048kB: nr=16 free=4 surplus=0\n"), "{text}");
    assert!(text.contains("node1:\n  cpulist: 8-15\n  distance: (absent)\n"), "{text}");
    assert!(!text.contains("possible"), "{text}");
    assert!(text.contains("numa_balancing: 1\n"), "{text}");
    assert!(text.contains("  hugepages-1048576kB: nr=2 free=2 resv=0 surplus=?\n"), "{text}");
    assert!(text.contains("transparent_hugepage enabled: always [madvise] never\n"), "{text}");
    assert!(text.contains("transparent_hugepage defrag: madvise\n"), "{text}");
    assert!(text.contains("0000-03-00.0 numa_node: 1\n0000-03-00.0 local_cpulist: 8-15\n"), "{text}");
}

#[test]
fn the_numa_report_survives_a_host_without_nodes() {
    let dir = PrivateTempDir::create("numa-none").unwrap();
    let roots = NumaRoots {
        nodes: &dir.path().join("n"),
        mm: &dir.path().join("m"),
        balancing: &dir.path().join("b"),
    };
    let text = text_of(&numa_report(&FsReader::default(), &roots, &[], "system/numa.txt")[0].data);
    assert!(text.starts_with("nodes: (none)\n"), "{text}");
    assert!(text.contains("huge pages: (none)\n"), "{text}");
}

#[test]
fn the_node_listing_is_bounded() {
    let dir = PrivateTempDir::create("numa-many").unwrap();
    for n in 0..NODES_MAX + 5 {
        put(dir.path(), &format!("node/node{n}/cpulist"), "0\n");
    }
    let roots = NumaRoots {
        nodes: &dir.path().join("node"),
        mm: &dir.path().join("m"),
        balancing: &dir.path().join("b"),
    };
    let text = text_of(&numa_report(&FsReader::default(), &roots, &[], "system/numa.txt")[0].data);
    assert_eq!(text.lines().filter(|l| l.starts_with("node")).count(), NODES_MAX);
}

#[test]
fn the_iommu_report_lists_units_words_and_group_types() {
    let dir = PrivateTempDir::create("iommu").unwrap();
    let root = dir.path();
    put(root, "drivers/intel-iommu/x", "");
    put(root, "units/dmar0/device/placeholder", "");
    std::fs::create_dir_all(root.join("units/dmar0/device")).unwrap();
    symlink(root.join("drivers/intel-iommu"), root.join("units/dmar0/device/driver")).unwrap();
    put(root, "units/dmar1/x", "");
    put(root, "groups/0/type", "DMA\n");
    put(root, "groups/1/type", "identity\n");
    put(root, "groups/2/type", "DMA-FQ\n");
    put(root, "groups/3/type", "DMA\n");
    put(root, "cmdline", "BOOT_IMAGE=/vmlinuz root=/dev/sda intel_iommu=on iommu=pt quiet iommu.strict=0\n");
    let roots = IommuRoots {
        units: &root.join("units"),
        groups: &root.join("groups"),
        cmdline: &root.join("cmdline"),
    };
    let out = iommu_report(&FsReader::default(), &roots, &["0000-03-00.0".to_owned()], "system/iommu.txt");
    let text = text_of(&out[0].data);
    assert!(text.contains("unit dmar0: driver intel-iommu\nunit dmar1: driver (none)\n"), "{text}");
    assert!(text.contains("cmdline: intel_iommu=on iommu=pt iommu.strict=0\n"), "{text}");
    assert!(text.contains("groups: 4, DMA 2, DMA-FQ 1, identity 1\n"), "{text}");
    assert!(text.contains("0000-03-00.0: see devices/0000-03-00.0/iommu.txt\n"), "{text}");
}

#[test]
fn the_iommu_report_says_none_without_an_iommu() {
    let dir = PrivateTempDir::create("iommu-none").unwrap();
    put(dir.path(), "cmdline", "quiet splash\n");
    let roots = IommuRoots {
        units: &dir.path().join("u"),
        groups: &dir.path().join("g"),
        cmdline: &dir.path().join("cmdline"),
    };
    let text = text_of(&iommu_report(&FsReader::default(), &roots, &[], "system/iommu.txt")[0].data);
    assert_eq!(text, "units: (none)\ncmdline: (none)\ngroups: 0\n");
}
