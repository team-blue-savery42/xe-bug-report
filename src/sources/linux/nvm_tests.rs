// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/nvm.rs`.

use super::*;
use crate::bundle::source::{Keep, ReadOutcome, ReadResult};
use std::cell::Cell;
use std::sync::Mutex;

use crate::procio::{PrivateTempDir, read_file_bounded};
use crate::sources::linux::testkit::{FsReader, put, text_of};

const AUX: &str = "xe.nvm.11520";
const REL: &str = "dumps/0000-03-00.0/";

/// A GPU directory with a flash device and its partitions, and a `/dev` with their nodes.
struct Flash {
    gpu: PrivateTempDir,
    dev: PrivateTempDir,
}

impl Flash {
    fn new() -> Self {
        Self { gpu: PrivateTempDir::create("nvm").unwrap(), dev: PrivateTempDir::create("nvm").unwrap() }
    }

    fn gpu(&self) -> &Path {
        self.gpu.path()
    }

    /// An MTD device `rel` below the auxiliary device `aux`, with its `/dev` node.
    fn mtd(&self, aux: &str, rel: &str, number: u32, name: &str, size: u64, contents: &[u8]) {
        let base = format!("{aux}/mtd/{rel}");
        put(self.gpu(), &format!("{base}/name"), format!("{name}\n"));
        put(self.gpu(), &format!("{base}/size"), format!("{size}\n"));
        put(self.dev.path(), &format!("mtd{number}ro"), contents);
    }

    /// The layout of an Arc Pro B70: the whole flash with four partitions nested below it.
    fn partitioned(&self, aux: &str) {
        self.mtd(aux, "mtd0", 0, aux, 8 << 20, b"whole");
        std::fs::create_dir_all(self.gpu().join(format!("{aux}/mtd/mtd0ro"))).unwrap();
        // The real tree also has an `mtd0` directory inside mtd0 that holds no MTD attributes.
        put(self.gpu(), &format!("{aux}/mtd/mtd0/mtd0/uevent"), "MAJOR=90\n");
        for (number, part, size, data) in [
            (1, "DESCRIPTOR", 4096, &b"desc"[..]),
            (2, "GSC", 5_558_272, b"gsc"),
            (3, "OptionROM", 2 << 20, b"rom"),
            (4, "DAM", 65536, b"dam"),
        ] {
            self.mtd(aux, &format!("mtd0/mtd{number}"), number, &format!("{aux}.{part}"), size, data);
        }
    }

    /// Reads the nodes for real, as the row does.
    fn images(&self, reader: &dyn Reader) -> Vec<Produced> {
        nvm_images(reader, self.gpu(), self.dev.path(), REL)
    }

    /// Reads the nodes through `read` and takes the time from `elapsed`.
    fn images_with(
        &self,
        read: &dyn Fn(&Path, Bytes) -> ReadResult,
        elapsed: &dyn Fn() -> Duration,
    ) -> Vec<Produced> {
        nvm_images_with(&FsReader::default(), self.gpu(), self.dev.path(), REL, read, elapsed)
    }

    /// A flash of four partitions that claim 100 MiB each, for the cap tests.
    fn big_partitions(&self) {
        self.mtd(AUX, "mtd0", 0, AUX, 400 << 20, b"");
        for number in 1..=4 {
            self.mtd(AUX, &format!("mtd0/mtd{number}"), number, &format!("{AUX}.P{number}"), 100 << 20, b"");
        }
    }
}

fn find<'a>(out: &'a [Produced], rel: &str) -> &'a Produced {
    out.iter().find(|p| p.rel_path == format!("{REL}{rel}")).unwrap_or_else(|| panic!("no {rel}"))
}

#[test]
fn aux_names_follow_the_driver_name() {
    for name in ["xe.nvm.11520", "i915.nvm.3", "xe.nvm.0"] {
        assert!(is_nvm_aux_name(name), "{name}");
    }
    for name in ["xe.nvm.", "xe.nvm", ".nvm.1", "xe.nvm.1a", "xe-nvm.1", "intel_dg_nvm.1", "xe.nvm.1/mtd"] {
        assert!(!is_nvm_aux_name(name), "{name}");
    }
}

#[test]
fn partitions_nested_below_the_whole_device_are_copied_one_by_one() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    let out = flash.images(&FsReader::default());
    let paths: Vec<&str> = out.iter().map(|p| p.rel_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "dumps/0000-03-00.0/nvm.txt",
            "dumps/0000-03-00.0/nvm-DESCRIPTOR.bin",
            "dumps/0000-03-00.0/nvm-GSC.bin",
            "dumps/0000-03-00.0/nvm-OptionROM.bin",
            "dumps/0000-03-00.0/nvm-DAM.bin",
        ]
    );
    assert!(out.iter().all(|p| p.status == Status::Collected));
    assert_eq!(find(&out, "nvm-GSC.bin").data, b"gsc");
    assert_eq!(find(&out, "nvm-GSC.bin").via, flash.dev.path().join("mtd2ro").to_string_lossy());
    let list = text_of(&find(&out, "nvm.txt").data);
    assert!(list.contains(&format!("GSC: name {AUX}.GSC size 5558272, read 3, sha256 ")), "{list}");
    assert!(list.contains(&sha256_hex(b"gsc")), "{list}");
    assert_eq!(list.lines().count(), 4, "{list}");
}

#[test]
fn the_i915_auxiliary_name_is_found_too() {
    let flash = Flash::new();
    flash.partitioned("i915.nvm.7");
    let out = flash.images(&FsReader::default());
    assert_eq!(out.len(), 5);
    assert_eq!(find(&out, "nvm-OptionROM.bin").data, b"rom");
    assert!(text_of(&find(&out, "nvm.txt").data).contains("name i915.nvm.7.DAM"));
}

#[test]
fn a_device_without_partitions_is_the_whole_flash() {
    let flash = Flash::new();
    flash.mtd(AUX, "mtd0", 0, AUX, 1 << 20, b"everything");
    let out = flash.images(&FsReader::default());
    assert_eq!(out.len(), 2);
    assert_eq!(find(&out, "nvm-flash.bin").data, b"everything");
    assert!(
        text_of(&find(&out, "nvm.txt").data).starts_with("flash: name xe.nvm.11520 size 1048576, read 10,")
    );
}

#[test]
fn directories_that_are_not_flash_are_left_alone() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    // Not an auxiliary device of a flash, an aux device without MTD, and a stray file.
    put(flash.gpu(), "xe.nvm.1x/mtd/mtd9/name", "x\n");
    put(flash.gpu(), "xe.pxp.5/mtd/mtd8/name", "x\n");
    std::fs::create_dir_all(flash.gpu().join("i915.nvm.2")).unwrap();
    put(flash.gpu(), "xe.nvm.4", "file");
    let reader = FsReader::default();
    assert_eq!(flash.images(&reader).len(), 5);
    assert!(reader.asked.lock().unwrap().iter().all(|p| !p.contains("mtd9") && !p.contains("mtd8")));
}

#[test]
fn a_gpu_without_a_flash_device_says_so() {
    let flash = Flash::new();
    let out = flash.images(&FsReader::default());
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].rel_path.as_str(), out[0].status), ("dumps/0000-03-00.0/nvm.txt", Status::Skipped));
    assert_eq!(out[0].reason, NONE_FOUND);
    let out = nvm_images(&FsReader::default(), Path::new("/nonexistent-gpu"), flash.dev.path(), REL);
    assert_eq!(out[0].status, Status::Skipped);
}

#[test]
fn names_are_made_safe_for_an_entry_and_not_repeated() {
    let flash = Flash::new();
    flash.mtd(AUX, "mtd0", 0, AUX, 100, b"w");
    std::fs::create_dir_all(flash.gpu().join(format!("{AUX}/mtd/mtd0ro"))).unwrap();
    flash.mtd(AUX, "mtd0/mtd1", 1, &format!("{AUX}.A/B c\u{e9}"), 10, b"one");
    flash.mtd(AUX, "mtd0/mtd2", 2, &format!("{AUX}.A/B c\u{e9}"), 10, b"two");
    flash.mtd(AUX, "mtd0/mtd3", 3, &format!("{AUX}."), 10, b"three");
    flash.mtd(AUX, "mtd0/mtd4", 4, "plain", 10, b"four");
    let out = flash.images(&FsReader::default());
    let paths: Vec<&str> = out.iter().skip(1).map(|p| p.rel_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "dumps/0000-03-00.0/nvm-A_B_c_.bin",
            "dumps/0000-03-00.0/nvm-A_B_c_-mtd2.bin",
            "dumps/0000-03-00.0/nvm-mtd3.bin",
            "dumps/0000-03-00.0/nvm-plain.bin",
        ]
    );
    assert!(crate::archive::zip::valid_entry_name(paths[0]));
}

#[test]
fn the_listing_of_devices_is_bounded() {
    let flash = Flash::new();
    for aux in 0..MAX_AUX + 3 {
        for mtd in 0..MAX_MTD + 3 {
            put(flash.gpu(), &format!("xe.nvm.{aux}/mtd/mtd{mtd}/name"), "x\n");
        }
    }
    let found = targets(flash.gpu());
    assert_eq!(found.len(), MAX_AUX * MAX_MTD);
    assert_eq!(found[0].aux, "xe.nvm.0");
}

/// A read that gives each node the bytes listed for it, at most the cap asked for, and records the
/// caps.
fn sized<'a>(
    lens: &'a [(u32, usize)],
    caps: &'a Mutex<Vec<u64>>,
) -> impl Fn(&Path, Bytes) -> ReadResult + 'a {
    move |path, cap| {
        caps.lock().unwrap().push(cap.get());
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let want = lens.iter().find(|(n, _)| name == format!("mtd{n}ro")).map_or(0, |(_, len)| *len);
        let len = want.min(usize::try_from(cap.get()).unwrap());
        ReadResult {
            outcome: ReadOutcome::Read,
            data: vec![1; len],
            truncated: want > len,
            ..ReadResult::default()
        }
    }
}

const MIB: usize = 1 << 20;

#[test]
fn a_partition_is_cut_at_its_cap() {
    let flash = Flash::new();
    flash.mtd(AUX, "mtd0", 0, AUX, 100 << 20, b"");
    let caps = Mutex::default();
    let out = flash.images_with(&sized(&[(0, 100 * MIB)], &caps), &|| Duration::ZERO);
    let image = find(&out, "nvm-flash.bin");
    assert_eq!((image.status, image.data.len() as u64), (Status::Truncated, NVM_PART_MAX.get()));
    assert_eq!(*caps.lock().unwrap(), [NVM_PART_MAX.get()]);
    assert!(text_of(&find(&out, "nvm.txt").data).contains("(cut at the size cap), sha256 "));
}

#[test]
fn the_total_is_a_hard_limit_met_exactly() {
    let flash = Flash::new();
    flash.big_partitions();
    let caps = Mutex::default();
    // 60 + 64 MiB are in, so the third gets the 4 MiB that are left, and the fourth nothing.
    let lens = [(1, 60 * MIB), (2, 64 * MIB), (3, 100 * MIB), (4, 100 * MIB)];
    let out = flash.images_with(&sized(&lens, &caps), &|| Duration::ZERO);
    let mib = |m: u64| Bytes::mib(m).get();
    assert_eq!(*caps.lock().unwrap(), [mib(64), mib(64), mib(4)]);
    let got = |name: &str| find(&out, name);
    assert_eq!(got("nvm-P1.bin").status, Status::Collected);
    assert_eq!(got("nvm-P2.bin").status, Status::Collected);
    assert_eq!((got("nvm-P3.bin").status, got("nvm-P3.bin").data.len() as u64), (Status::Truncated, mib(4)));
    assert_eq!(got("nvm-P4.bin").status, Status::Skipped);
    assert_eq!(got("nvm-P4.bin").reason, "the total cap of 128 MiB is used up");
    assert!(got("nvm-P4.bin").data.is_empty());
    let total: usize = out.iter().filter(|p| p.rel_path.ends_with(".bin")).map(|p| p.data.len()).sum();
    assert_eq!(total as u64, NVM_TOTAL_MAX.get());
    assert!(
        text_of(&got("nvm.txt").data).contains("P4: name xe.nvm.11520.P4 size 104857600, skipped: the total")
    );
}

#[test]
fn the_size_attribute_does_not_limit_what_is_kept_and_may_be_missing() {
    let flash = Flash::new();
    flash.mtd(AUX, "mtd0", 0, AUX, 0, b"");
    flash.mtd(AUX, "mtd0/mtd1", 1, &format!("{AUX}.SMALL"), 10, b"");
    flash.mtd(AUX, "mtd0/mtd2", 2, &format!("{AUX}.NOSIZE"), 10, b"");
    std::fs::remove_file(flash.gpu().join(format!("{AUX}/mtd/mtd0/mtd2/size"))).unwrap();
    let caps = Mutex::default();
    let out = flash.images_with(&sized(&[(1, 100), (2, 50)], &caps), &|| Duration::ZERO);
    assert_eq!(find(&out, "nvm-SMALL.bin").data.len(), 100);
    assert_eq!(find(&out, "nvm-NOSIZE.bin").data.len(), 50);
    let list = text_of(&find(&out, "nvm.txt").data);
    assert!(list.contains("SMALL: name xe.nvm.11520.SMALL size 10, read 100, sha256 "), "{list}");
    assert!(list.contains("NOSIZE: name xe.nvm.11520.NOSIZE size unknown, read 50, sha256 "), "{list}");
}

#[test]
fn no_partition_is_started_after_the_time_budget() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    let asked = Cell::new(0u32);
    // The clock is looked at once per partition: two start in time, the others do not.
    let clock = || {
        asked.set(asked.get() + 1);
        if asked.get() > 2 { START_LIMIT } else { Duration::ZERO }
    };
    let caps = Mutex::default();
    let out = flash.images_with(&sized(&[(1, 4), (2, 4), (3, 4), (4, 4)], &caps), &clock);
    assert_eq!(caps.lock().unwrap().len(), 2);
    assert_eq!(find(&out, "nvm-DESCRIPTOR.bin").status, Status::Collected);
    assert_eq!(find(&out, "nvm-GSC.bin").status, Status::Collected);
    for late in ["nvm-OptionROM.bin", "nvm-DAM.bin"] {
        let part = find(&out, late);
        assert_eq!((part.status, part.reason.as_str()), (Status::Skipped, "not started after 150 s"));
    }
    let list = text_of(&find(&out, "nvm.txt").data);
    assert_eq!(list.lines().count(), 4, "{list}");
    assert!(
        list.contains("DAM: name xe.nvm.11520.DAM size 65536, skipped: not started after 150 s"),
        "{list}"
    );
}

#[test]
fn a_denied_read_is_needs_root_and_a_missing_node_is_reported() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    std::fs::remove_file(flash.dev.path().join("mtd3ro")).unwrap();
    let read = |path: &Path, cap: Bytes| {
        if path.ends_with("mtd1ro") {
            return ReadResult { outcome: ReadOutcome::Denied, ..ReadResult::default() };
        }
        read_file_bounded(path, cap, Keep::Head)
    };
    let out = flash.images_with(&read, &|| Duration::ZERO);
    let desc = find(&out, "nvm-DESCRIPTOR.bin");
    assert_eq!((desc.status, desc.reason.as_str()), (Status::Skipped, "needs root"));
    let rom = find(&out, "nvm-OptionROM.bin");
    assert_eq!(rom.status, Status::Skipped);
    assert!(rom.reason.ends_with("mtd3ro does not exist"), "{}", rom.reason);
    assert_eq!(find(&out, "nvm-GSC.bin").status, Status::Collected);
    let list = text_of(&find(&out, "nvm.txt").data);
    assert!(
        list.contains("DESCRIPTOR: name xe.nvm.11520.DESCRIPTOR size 4096, skipped: needs root"),
        "{list}"
    );
}

#[test]
fn a_failed_read_is_failed_and_does_not_count_against_the_total() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    let read = |path: &Path, cap: Bytes| {
        if path.ends_with("mtd2ro") {
            let error = "Input/output error".to_owned();
            return ReadResult { outcome: ReadOutcome::Failed, error, ..ReadResult::default() };
        }
        read_file_bounded(path, cap, Keep::Head)
    };
    let out = flash.images_with(&read, &|| Duration::ZERO);
    let gsc = find(&out, "nvm-GSC.bin");
    assert_eq!((gsc.status, gsc.reason.as_str()), (Status::Failed, "Input/output error"));
    assert!(
        text_of(&find(&out, "nvm.txt").data)
            .contains("GSC: name xe.nvm.11520.GSC size 5558272, failed: Input/output error")
    );
    assert_eq!(find(&out, "nvm-DAM.bin").status, Status::Collected);
}

#[test]
fn the_real_read_copies_the_nodes_and_only_read_only_ones_are_opened() {
    let flash = Flash::new();
    flash.partitioned(AUX);
    let out = flash.images(&FsReader::default());
    assert_eq!(find(&out, "nvm-GSC.bin").data, b"gsc");
    let asked = Mutex::new(Vec::new());
    let read = |path: &Path, cap: Bytes| {
        asked.lock().unwrap().push(path.to_string_lossy().into_owned());
        read_file_bounded(path, cap, Keep::Head)
    };
    flash.images_with(&read, &|| Duration::ZERO);
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 4);
    assert!(asked.iter().all(|p| p.starts_with(flash.dev.path().to_str().unwrap()) && p.ends_with("ro")));
}
