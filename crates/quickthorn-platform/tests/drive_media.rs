//! Removable-media classification fixtures. Pure inputs, no native probe.
//! Covers the platform-drives scenarios on every OS.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_platform::drives::{
    bus_type_from_storage_descriptor, classify_linux_media, classify_macos_media,
    classify_windows_media, linux_drive_from_fixture, read_linux_block_media,
    windows_drive_from_fixture, windows_volume_device_path, DriveAccess, DriveCache, DriveEntry,
    DriveProbe, DriveSnapshot, LinuxDriveFixture, LinuxMediaInput, MacosMediaInput, MediaKind,
    VolumeKind, WindowsDriveFixture, WindowsMediaInput, IOCTL_STORAGE_QUERY_PROPERTY,
};

fn windows_media(drive_type: u32, bus_type: Option<u32>) -> MediaKind {
    classify_windows_media(WindowsMediaInput {
        drive_type,
        bus_type,
    })
}

#[test]
fn windows_removable_optical_and_usb_are_removable_sata_is_fixed() {
    // GetDriveTypeW: removable = 2, fixed = 3, cdrom = 5.
    // STORAGE_BUS_TYPE: USB = 7, SATA = 11. SATA must not match the USB result.
    let removable = windows_media(2, None);
    let optical = windows_media(5, None);
    let usb_fixed = windows_media(3, Some(7));
    let sata_fixed = windows_media(3, Some(11));

    assert_eq!(removable, MediaKind::Removable);
    assert_eq!(optical, MediaKind::Removable);
    assert_eq!(usb_fixed, MediaKind::Removable);
    assert_eq!(sata_fixed, MediaKind::Fixed);
    assert_ne!(usb_fixed, sata_fixed);
}

#[test]
fn windows_sd_and_mmc_buses_are_removable() {
    // STORAGE_BUS_TYPE Sd = 12, Mmc = 13. A non-removable bus must stay fixed.
    assert_eq!(windows_media(3, Some(12)), MediaKind::Removable);
    assert_eq!(windows_media(3, Some(13)), MediaKind::Removable);
    assert_eq!(windows_media(3, Some(17)), MediaKind::Fixed);
}

#[test]
fn windows_bus_query_failure_keeps_fixed_drive_with_kind_and_capacity() {
    let total = 64 * 1024;
    let available = 8 * 1024;
    let entry = windows_drive_from_fixture(WindowsDriveFixture {
        root: r"D:\",
        label: "D:",
        system_drive: Some("C:"),
        drive_type: 3,
        bus_type: None,
        total_bytes: Some(total),
        available_bytes: Some(available),
    })
    .expect("a fixed drive whose bus query failed must still be enumerated");

    assert_eq!(entry.kind, VolumeKind::Local);
    assert_eq!(entry.media, MediaKind::Fixed);
    assert_eq!(entry.total_bytes, Some(total));
    assert_eq!(entry.available_bytes, Some(available));
    assert_eq!(entry.label, "D:");
}

#[test]
fn windows_unassigned_letter_is_not_enumerated() {
    let entry = windows_drive_from_fixture(WindowsDriveFixture {
        root: r"A:\",
        label: "A:",
        system_drive: Some("C:"),
        drive_type: 1,
        bus_type: None,
        total_bytes: Some(1),
        available_bytes: Some(1),
    });
    assert!(entry.is_none());
}

#[test]
fn windows_network_entries_report_unknown_media() {
    let remote = windows_drive_from_fixture(WindowsDriveFixture {
        root: r"Z:\",
        label: "Z:",
        system_drive: Some("C:"),
        drive_type: 4,
        bus_type: Some(7),
        total_bytes: Some(10),
        available_bytes: Some(4),
    })
    .expect("mapped drive stays enumerated");
    let unc = windows_drive_from_fixture(WindowsDriveFixture {
        root: r"\\nas\share",
        label: r"\\nas\share",
        system_drive: Some("C:"),
        drive_type: 2,
        bus_type: Some(7),
        total_bytes: Some(10),
        available_bytes: Some(4),
    })
    .expect("UNC root stays enumerated");

    assert_eq!(remote.kind, VolumeKind::Network);
    assert_eq!(remote.media, MediaKind::Unknown);
    assert_eq!(remote.total_bytes, Some(10));
    assert_eq!(unc.kind, VolumeKind::Network);
    assert_eq!(unc.media, MediaKind::Unknown);
    assert_ne!(remote.media, MediaKind::Removable);
}

#[test]
fn linux_root_media_path_and_nfs_classify_differently() {
    let root = classify_linux_media(LinuxMediaInput {
        mount_point: "/",
        fs_type: "ext4",
        device_removable: Some(false),
        parent_removable: Some(false),
        on_usb: false,
    });
    let stick = classify_linux_media(LinuxMediaInput {
        mount_point: "/run/media/user/STICK",
        fs_type: "vfat",
        device_removable: Some(false),
        parent_removable: None,
        on_usb: false,
    });
    let nfs = classify_linux_media(LinuxMediaInput {
        mount_point: "/mnt/nas",
        fs_type: "nfs",
        device_removable: Some(true),
        parent_removable: Some(true),
        on_usb: true,
    });

    assert_eq!(root, MediaKind::Fixed);
    assert_eq!(stick, MediaKind::Removable);
    assert_eq!(nfs, MediaKind::Unknown);
    assert_ne!(root, stick);
    assert_ne!(stick, nfs);
}

#[test]
fn linux_unreadable_flag_outside_media_paths_keeps_unknown_entry() {
    let total = 4096;
    let available = 512;
    let entry = linux_drive_from_fixture(LinuxDriveFixture {
        mount_point: "/home",
        fs_type: "ext4",
        device_removable: None,
        parent_removable: None,
        on_usb: false,
        total_bytes: Some(total),
        available_bytes: Some(available),
    });

    assert_eq!(entry.kind, VolumeKind::Local);
    assert_eq!(entry.media, MediaKind::Unknown);
    assert_eq!(entry.total_bytes, Some(total));
    assert_eq!(entry.available_bytes, Some(available));
    assert_eq!(entry.root.as_os_str(), "/home");
}

#[test]
fn linux_usb_or_parent_flag_is_removable_and_zero_flag_is_fixed() {
    let usb_disk = classify_linux_media(LinuxMediaInput {
        mount_point: "/",
        fs_type: "ext4",
        device_removable: Some(false),
        parent_removable: Some(false),
        on_usb: true,
    });
    let parent_flag = classify_linux_media(LinuxMediaInput {
        mount_point: "/mnt/card",
        fs_type: "vfat",
        device_removable: Some(false),
        parent_removable: Some(true),
        on_usb: false,
    });
    let fixed_disk = classify_linux_media(LinuxMediaInput {
        mount_point: "/mnt/data",
        fs_type: "xfs",
        device_removable: None,
        parent_removable: Some(false),
        on_usb: false,
    });
    let media_dir = classify_linux_media(LinuxMediaInput {
        mount_point: "/media/user/DISK",
        fs_type: "ext4",
        device_removable: Some(false),
        parent_removable: Some(false),
        on_usb: false,
    });
    let ssh = classify_linux_media(LinuxMediaInput {
        mount_point: "/media/ssh",
        fs_type: "fuse.sshfs",
        device_removable: Some(true),
        parent_removable: None,
        on_usb: true,
    });

    assert_eq!(usb_disk, MediaKind::Removable);
    assert_eq!(parent_flag, MediaKind::Removable);
    assert_eq!(fixed_disk, MediaKind::Fixed);
    assert_eq!(media_dir, MediaKind::Removable);
    // Not network-kind (the probe classes only nfs/cifs/smb as Network), so
    // the `/media` rule applies (group-2 review, spec: `unknown` is for
    // network-kind entries).
    assert_eq!(ssh, MediaKind::Removable);
    assert_ne!(usb_disk, fixed_disk);
}

#[test]
fn macos_non_boot_volumes_are_removable_other_local_is_fixed_network_is_unknown() {
    let stick = classify_macos_media(MacosMediaInput {
        mount_point: "/Volumes/Stick",
        boot_volume: false,
        network: false,
    });
    let boot_on_volumes = classify_macos_media(MacosMediaInput {
        mount_point: "/Volumes/Macintosh HD",
        boot_volume: true,
        network: false,
    });
    let data = classify_macos_media(MacosMediaInput {
        mount_point: "/System/Volumes/Data",
        boot_volume: false,
        network: false,
    });
    let root = classify_macos_media(MacosMediaInput {
        mount_point: "/",
        boot_volume: true,
        network: false,
    });
    let share = classify_macos_media(MacosMediaInput {
        mount_point: "/Volumes/share",
        boot_volume: false,
        network: true,
    });

    assert_eq!(stick, MediaKind::Removable);
    assert_eq!(boot_on_volumes, MediaKind::Fixed);
    assert_eq!(data, MediaKind::Fixed);
    assert_eq!(root, MediaKind::Fixed);
    assert_eq!(share, MediaKind::Unknown);
    assert_ne!(stick, boot_on_volumes);
    assert_ne!(stick, share);
}

#[test]
fn reading_cached_media_does_not_probe_again_until_refresh() {
    struct CountingProbe {
        calls: Arc<AtomicUsize>,
        snapshot: DriveSnapshot,
    }

    impl DriveProbe for CountingProbe {
        fn probe(&self) -> DriveSnapshot {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.snapshot.clone()
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let snapshot = DriveSnapshot {
        entries: vec![DriveEntry {
            root: PathBuf::from("/mnt/stick"),
            label: "stick".to_owned(),
            kind: VolumeKind::Local,
            media: MediaKind::Removable,
            access: DriveAccess::Reachable,
            total_bytes: Some(100),
            available_bytes: Some(40),
            smb_identity: None,
        }],
        errors: Vec::new(),
    };
    let cache = DriveCache::new(Box::new(CountingProbe {
        calls: Arc::clone(&calls),
        snapshot,
    }));

    assert_eq!(cache.read().entries[0].media, MediaKind::Removable);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    for _ in 0..4 {
        let cached = cache.read();
        assert_eq!(cached.entries[0].media, MediaKind::Removable);
        assert_eq!(cached.entries[0].total_bytes, Some(100));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "reading media from the cached snapshot must not probe again"
    );
    assert_eq!(cache.refresh().entries[0].media, MediaKind::Removable);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn storage_descriptor_bus_type_reads_usb_not_sata_and_rejects_a_short_buffer() {
    fn descriptor(bus: u32, size: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 36];
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        bytes[28..32].copy_from_slice(&bus.to_le_bytes());
        bytes
    }

    let usb = bus_type_from_storage_descriptor(&descriptor(7, 32));
    let sata = bus_type_from_storage_descriptor(&descriptor(11, 32));
    assert_eq!(usb, Some(7));
    assert_eq!(sata, Some(11));
    assert_ne!(usb, sata);
    assert_eq!(bus_type_from_storage_descriptor(&descriptor(7, 16)), None);
    assert_eq!(bus_type_from_storage_descriptor(&[0u8; 8]), None);

    let ioctl = (0x2d_u32 << 16) | (0x0500 << 2);
    assert_eq!(IOCTL_STORAGE_QUERY_PROPERTY, ioctl);
}

#[test]
fn windows_volume_device_path_is_the_storage_query_target() {
    assert_eq!(
        windows_volume_device_path(r"C:\").as_deref(),
        Some(r"\\.\C:")
    );
    assert_eq!(
        windows_volume_device_path(r"z:/").as_deref(),
        Some(r"\\.\Z:")
    );
    assert_eq!(windows_volume_device_path(r"\\nas\share"), None);
}

#[test]
fn linux_sysfs_reader_uses_parent_flag_and_usb_path() {
    let root = tempfile::tempdir().expect("sysfs fixture");
    let block = root.path();
    fs::create_dir(block.join("sdb1")).expect("sdb1");
    fs::write(block.join("sdb1").join("removable"), "0\n").expect("sdb1 flag");
    fs::create_dir(block.join("sdb")).expect("sdb");
    fs::write(block.join("sdb").join("removable"), "1\n").expect("sdb flag");
    fs::write(
        block.join("sdb1").join("devpath"),
        "/sys/devices/pci0000:00/usb2/2-1/block/sdb/sdb1\n",
    )
    .expect("usb path");

    fs::create_dir(block.join("nvme0n1")).expect("nvme");
    fs::write(block.join("nvme0n1").join("removable"), "0\n").expect("nvme flag");
    fs::write(
        block.join("nvme0n1").join("devpath"),
        "/sys/devices/pci0000:00/nvme/nvme0/nvme0n1\n",
    )
    .expect("nvme path");
    fs::create_dir(block.join("nvme0n1p2")).expect("nvme partition");
    fs::write(block.join("nvme0n1p2").join("removable"), "0\n").expect("partition flag");

    let usb = read_linux_block_media(block, "/dev/sdb1");
    let nvme = read_linux_block_media(block, "/dev/nvme0n1");
    let partition = read_linux_block_media(block, "/dev/nvme0n1p2");
    let missing = read_linux_block_media(block, "/dev/sda1");

    assert_eq!(usb.device_removable, Some(false));
    assert_eq!(usb.parent_removable, Some(true));
    assert!(usb.on_usb);
    assert_eq!(nvme.device_removable, Some(false));
    assert_eq!(nvme.parent_removable, None);
    assert!(!nvme.on_usb);
    assert_eq!(partition.device_removable, Some(false));
    assert_eq!(partition.parent_removable, Some(false));
    assert!(!partition.on_usb);
    assert_ne!(usb.on_usb, nvme.on_usb);
    assert_eq!(missing.device_removable, None);
    assert_eq!(missing.parent_removable, None);
    assert!(!missing.on_usb);
}
