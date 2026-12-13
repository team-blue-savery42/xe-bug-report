// SPDX-License-Identifier: MIT
//! Unit tests for `src/sources/linux/session.rs`. The `loginctl` output is as a Plasma laptop
//! printed it; the debugfs tree is built in a temporary directory.

use super::*;
use crate::pci::PciAddress;
use crate::procio::PrivateTempDir;
use crate::sources::linux::testkit::{FsReader, put};

/// `loginctl list-sessions --no-legend` with a desktop session and the user's service manager.
const LIST: &str =
    "3 1000 someone seat0 1350 user    tty1 no -\n4 1000 someone -     1395 manager -    no -\n";

/// `loginctl show-session 3 4 -p ...`, plus a property that was not asked for.
const SHOW: &str = "Id=3\nType=wayland\nClass=user\nDesktop=KDE\nSeat=seat0\nTTY=tty1\nVTNr=1\n\
State=active\nActive=yes\nRemote=no\nService=sddm\nName=someone\n\n\
Id=4\nType=unspecified\nClass=manager\nDesktop=\nSeat=\nTTY=\nVTNr=0\nState=active\nActive=no\n\
Remote=no\nService=\n";

/// A `clients` file of a current kernel: the compositor is master, a browser process has a space
/// in its command.
const CLIENTS: &str = "             command  tgid dev master a   uid      magic                     name    id\n\
             kwin_wayland  1350   0   y    y  1000          0                  <unset>     4\n\
              Web Content  4021 128   n    n  1000          0                  <unset>    17\n";

/// The older format, without the name and id columns.
const CLIENTS_OLD: &str = "             command   pid dev master a   uid      magic\n\
                     Xorg  2210   0   y    y     0          0\n";

#[test]
fn session_ids_are_the_first_word_of_each_line() {
    assert_eq!(session_ids(LIST), ["3", "4"]);
    assert_eq!(session_ids("c1 120 gdm seat0\n../x 1 a\n\n"), ["c1"]);
}

#[test]
fn sessions_keep_only_the_properties_asked_for() {
    let sessions = parse_sessions(SHOW);
    assert_eq!(sessions.len(), 2);
    assert!(sessions[0].iter().all(|(key, _)| key != "Name"), "{sessions:?}");
    assert_eq!(session_line(&sessions[0]), "session 3 on seat0 (tty1): wayland, desktop KDE, active");
    assert!(is_person(&sessions[0]));
    assert!(!is_person(&sessions[1]));
    assert_eq!(session_line(&sessions[1]), "session 4: unspecified, active");
}

#[test]
fn the_master_is_found_with_spaces_in_commands_and_in_the_old_format() {
    assert_eq!(drm_masters(CLIENTS), [("kwin_wayland".to_owned(), "1350".to_owned())]);
    assert_eq!(drm_masters(CLIENTS_OLD), [("Xorg".to_owned(), "2210".to_owned())]);
    let browser = CLIENTS.replace("   y    y", "   n    y").replace("128   n", "128   y");
    assert_eq!(drm_masters(&browser), [("Web Content".to_owned(), "4021".to_owned())]);
    assert_eq!(drm_masters(""), []);
    let twice = format!(
        "{CLIENTS}      systemd-logind   716   1   y    y     0          0                  <unset>    11\n\
         {}\n",
        CLIENTS.lines().nth(1).unwrap()
    );
    assert_eq!(
        drm_masters(&twice),
        [("kwin_wayland".to_owned(), "1350".to_owned()), ("systemd-logind".to_owned(), "716".to_owned())]
    );
}

#[test]
fn each_gpu_gets_its_master_or_the_reason_there_is_none() {
    let dir = PrivateTempDir::create("xe-bug-report-test-").unwrap();
    let root = dir.path();
    put(root, "0/name", "i915 dev=0000:00:02.0 unique=0000:00:02.0\n");
    put(root, "0/clients", CLIENTS);
    put(root, "1/name", "xe dev=0000:03:00.0 unique=0000:03:00.0\n");
    put(root, "1/clients", CLIENTS.lines().next().unwrap());
    let devices = [
        GpuDevice { bdf: PciAddress { domain: 0, bus: 0, device: 2, function: 0 }, os_path: String::new() },
        GpuDevice { bdf: PciAddress { domain: 0, bus: 3, device: 0, function: 0 }, os_path: String::new() },
        GpuDevice { bdf: PciAddress { domain: 0, bus: 9, device: 0, function: 0 }, os_path: String::new() },
    ];
    let (mut results, mut details) = (Vec::new(), String::new());
    masters(&FsReader::default(), root, &devices, &mut results, &mut details);
    assert_eq!(
        results,
        [
            "0000:00:02.0: DRM master kwin_wayland (pid 1350)",
            "0000:03:00.0: no DRM master",
            "0000:09:00.0: no debugfs directory for the device",
        ]
    );
    assert!(details.contains("[0000:00:02.0] "), "{details}");
    assert!(details.contains("Web Content  4021"), "{details}");

    let (mut results, mut details) = (Vec::new(), String::new());
    masters(&FsReader::default(), &root.join("absent"), &devices, &mut results, &mut details);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(results[0].starts_with("DRM master: "), "{results:?}");
}
