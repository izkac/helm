//! Removable-media classifiers, plus the fixture-friendly readers the probes call.
//!
//! Classifiers take plain inputs and compile on every OS. The sysfs reader and
//! the storage-descriptor parser do too; the Windows `DeviceIoControl` call
//! stays in the native probe. Native probes call these from the cached enumeration.

use std::path::PathBuf;

use super::{DriveAccess, DriveEntry, VolumeKind};

/// Coarse storage speed class for a volume, used to tailor speed-limit presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StorageTier {
    /// PCIe NVMe solid-state drive.
    Nvme,
    /// Non-rotational local solid-state drive (SATA/SAS/virtual SSD).
    Ssd,
    /// Rotational local hard disk drive.
    Hdd,
    /// Removable USB/SD/MMC or optical media.
    Removable,
    /// Network filesystem or remote share (SMB/NFS/CIFS).
    Network,
    /// Storage class could not be determined.
    #[default]
    Unknown,
}

impl StorageTier {
    /// Return the slower (bottleneck) tier between two endpoints.
    /// An [`Self::Unknown`] endpoint defers to any known tier.
    pub const fn slower(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, known) | (known, Self::Unknown) => known,
            (a, b) if a.rank() <= b.rank() => a,
            (_, b) => b,
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Network => 0,
            Self::Removable => 1,
            Self::Hdd => 2,
            Self::Ssd => 3,
            Self::Nvme => 4,
            Self::Unknown => 5,
        }
    }
}

/// Whether an enumerated volume is fixed, removable, or not classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MediaKind {
    /// An internal or other non-removable volume.
    Fixed,
    /// Removable or optical media, including a fixed-type drive on a USB, SD, or MMC bus.
    Removable,
    /// Network volumes, and local volumes no source could classify.
    #[default]
    Unknown,
}

impl MediaKind {
    /// Stable token printed by `quickthorn-cli drives` and accepted in drive fixtures.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Removable => "removable",
            Self::Unknown => "unknown",
        }
    }

    /// Parse a fixture token. Unknown strings are refused by the caller.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "fixed" => Some(Self::Fixed),
            "removable" => Some(Self::Removable),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Win32 `GetDriveTypeW` values (`winbase.h`).
pub const WINDOWS_DRIVE_UNKNOWN: u32 = 0;
pub const WINDOWS_DRIVE_NO_ROOT_DIR: u32 = 1;
pub const WINDOWS_DRIVE_REMOVABLE: u32 = 2;
pub const WINDOWS_DRIVE_FIXED: u32 = 3;
pub const WINDOWS_DRIVE_REMOTE: u32 = 4;
pub const WINDOWS_DRIVE_CDROM: u32 = 5;

/// `STORAGE_BUS_TYPE` values from the Windows SDK 10.0.19041 `ntddstor.h`
/// enum `_STORAGE_BUS_TYPE` (`BusTypeUnknown = 0`, then sequential).
pub const STORAGE_BUS_TYPE_USB: u32 = 7;
pub const STORAGE_BUS_TYPE_SD: u32 = 12;
pub const STORAGE_BUS_TYPE_MMC: u32 = 13;
pub const STORAGE_BUS_TYPE_NVME: u32 = 17;

/// `STORAGE_PROPERTY_ID::StorageDeviceSeekPenaltyProperty` (`ntddstor.h`).
pub const STORAGE_PROPERTY_DEVICE_SEEK_PENALTY: u32 = 7;

/// Drive type plus the storage-property bus type.
///
/// `bus_type: None` means the query failed or was not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsMediaInput {
    pub drive_type: u32,
    pub bus_type: Option<u32>,
}

/// One Windows volume row for fixture enumeration, including a failed bus query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsDriveFixture<'a> {
    pub root: &'a str,
    pub label: &'a str,
    pub system_drive: Option<&'a str>,
    pub drive_type: u32,
    pub bus_type: Option<u32>,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
}

/// Linux mount plus the sysfs facts the probe managed to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxMediaInput<'a> {
    pub mount_point: &'a str,
    pub fs_type: &'a str,
    /// `removable` for the block device. `None` means the file was unreadable.
    pub device_removable: Option<bool>,
    /// `removable` for the parent disk. `None` means unreadable or no parent.
    pub parent_removable: Option<bool>,
    pub on_usb: bool,
}

/// Linux fixture row. Classification failure still returns the entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxDriveFixture<'a> {
    pub mount_point: &'a str,
    pub fs_type: &'a str,
    pub device_removable: Option<bool>,
    pub parent_removable: Option<bool>,
    pub on_usb: bool,
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
}

/// macOS mount-table facts. `boot_volume` is the mount at `/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosMediaInput<'a> {
    pub mount_point: &'a str,
    pub boot_volume: bool,
    pub network: bool,
}

/// Network volumes never carry a removable/fixed answer.
pub(crate) fn media_for_volume(kind: VolumeKind, media: MediaKind) -> MediaKind {
    if kind == VolumeKind::Network {
        MediaKind::Unknown
    } else {
        media
    }
}

pub fn classify_windows_storage(
    drive_type: u32,
    bus_type: Option<u32>,
    seeks_penalty: Option<bool>,
) -> StorageTier {
    match drive_type {
        WINDOWS_DRIVE_REMOTE => StorageTier::Network,
        WINDOWS_DRIVE_REMOVABLE | WINDOWS_DRIVE_CDROM => StorageTier::Removable,
        WINDOWS_DRIVE_FIXED => {
            if is_removable_storage_bus(bus_type) {
                StorageTier::Removable
            } else if bus_type == Some(STORAGE_BUS_TYPE_NVME) {
                StorageTier::Nvme
            } else if seeks_penalty == Some(true) {
                StorageTier::Hdd
            } else if seeks_penalty == Some(false) {
                StorageTier::Ssd
            } else {
                StorageTier::Unknown
            }
        }
        _ => StorageTier::Unknown,
    }
}

pub fn classify_linux_storage(
    mount_point: &str,
    fs_type: &str,
    device_source: &str,
    media: LinuxBlockMedia,
    rotational: Option<bool>,
) -> StorageTier {
    if linux_media_network_fs(fs_type) {
        return StorageTier::Network;
    }
    let removable = media.device_removable == Some(true)
        || media.parent_removable == Some(true)
        || media.on_usb
        || linux_mount_on_removable_path(mount_point);
    if removable {
        return StorageTier::Removable;
    }
    if let Some(name) = block_name_from_dev_source(device_source) {
        if name.starts_with("nvme") {
            return StorageTier::Nvme;
        }
    }
    match rotational {
        Some(true) => StorageTier::Hdd,
        Some(false) => StorageTier::Ssd,
        None => StorageTier::Unknown,
    }
}

pub fn classify_macos_storage(
    mount_point: &str,
    boot_volume: bool,
    network: bool,
    apple_silicon: bool,
) -> StorageTier {
    if network {
        return StorageTier::Network;
    }
    if !boot_volume && macos_volumes_mount(mount_point) {
        return StorageTier::Removable;
    }
    if boot_volume {
        if apple_silicon {
            StorageTier::Nvme
        } else {
            StorageTier::Ssd
        }
    } else {
        StorageTier::Ssd
    }
}

/// Read `queue/rotational` for a `/dev/<name>` source (or its parent disk).
///
/// `"0"` is non-rotational (`Some(false)`), `"1"` is rotational (`Some(true)`).
pub fn read_linux_rotational_flag(
    sysfs_block_root: &std::path::Path,
    device_source: &str,
) -> Option<bool> {
    let name = block_name_from_dev_source(device_source)?;
    read_rotational_file(&sysfs_block_root.join(&name)).or_else(|| {
        parent_block_name(&name)
            .and_then(|parent| read_rotational_file(&sysfs_block_root.join(parent)))
    })
}

fn read_rotational_file(device_dir: &std::path::Path) -> Option<bool> {
    let text = std::fs::read_to_string(device_dir.join("queue").join("rotational")).ok()?;
    match text.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

/// `DEVICE_SEEK_PENALTY_DESCRIPTOR.IncursSeekPenalty` at byte 8, when `Size` covers it.
pub fn seek_penalty_from_descriptor(bytes: &[u8]) -> Option<bool> {
    const PENALTY_OFFSET: usize = 8;
    if bytes.len() <= PENALTY_OFFSET {
        return None;
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let penalty_end = u32::try_from(PENALTY_OFFSET + 1).ok()?;
    if size < penalty_end {
        return None;
    }
    Some(bytes[PENALTY_OFFSET] != 0)
}

/// Normalized `X:\` drive root for a Windows local path (including `\\?\X:\...`),
/// or `None` for non-letter / UNC paths.
pub fn windows_drive_root_from_path(path: &std::path::Path) -> Option<String> {
    let raw = path.to_str()?;
    let trimmed = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix(r"\\.\"))
        .unwrap_or(raw);
    let mut chars = trimmed.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() || !trimmed[letter.len_utf8()..].starts_with(':') {
        return None;
    }
    Some(format!("{}:\\", letter.to_ascii_uppercase()))
}

pub fn classify_windows_media(input: WindowsMediaInput) -> MediaKind {
    match input.drive_type {
        WINDOWS_DRIVE_REMOVABLE | WINDOWS_DRIVE_CDROM => MediaKind::Removable,
        WINDOWS_DRIVE_REMOTE => MediaKind::Unknown,
        WINDOWS_DRIVE_FIXED => {
            if is_removable_storage_bus(input.bus_type) {
                MediaKind::Removable
            } else {
                MediaKind::Fixed
            }
        }
        _ => MediaKind::Unknown,
    }
}

fn is_removable_storage_bus(bus_type: Option<u32>) -> bool {
    matches!(
        bus_type,
        Some(STORAGE_BUS_TYPE_USB | STORAGE_BUS_TYPE_SD | STORAGE_BUS_TYPE_MMC)
    )
}

pub fn classify_linux_media(input: LinuxMediaInput<'_>) -> MediaKind {
    if linux_media_network_fs(input.fs_type) {
        return MediaKind::Unknown;
    }
    let flag_set = input.device_removable == Some(true) || input.parent_removable == Some(true);
    if flag_set || input.on_usb || linux_mount_on_removable_path(input.mount_point) {
        return MediaKind::Removable;
    }
    let flag_reads_zero =
        input.device_removable == Some(false) || input.parent_removable == Some(false);
    if flag_reads_zero {
        MediaKind::Fixed
    } else {
        MediaKind::Unknown
    }
}

pub fn classify_macos_media(input: MacosMediaInput<'_>) -> MediaKind {
    if input.network {
        return MediaKind::Unknown;
    }
    if !input.boot_volume && macos_volumes_mount(input.mount_point) {
        return MediaKind::Removable;
    }
    MediaKind::Fixed
}

/// Build one Windows entry from fixture facts.
///
/// `None` is only an unassigned letter (`DRIVE_NO_ROOT_DIR`). A failed bus
/// query still returns the fixed drive, with the capacity the caller supplied.
pub fn windows_drive_from_fixture(row: WindowsDriveFixture<'_>) -> Option<DriveEntry> {
    let kind = super::classify_windows_volume(row.root, row.system_drive, row.drive_type)?;
    let media = media_for_volume(
        kind,
        classify_windows_media(WindowsMediaInput {
            drive_type: row.drive_type,
            bus_type: row.bus_type,
        }),
    );
    Some(DriveEntry {
        root: PathBuf::from(row.root),
        label: row.label.to_owned(),
        kind,
        media,
        access: DriveAccess::Unknown,
        total_bytes: row.total_bytes,
        available_bytes: row.available_bytes,
        smb_identity: super::SmbIdentity::from_unc(row.root),
    })
}

/// Build one Linux entry. Unreadable sysfs outside `/media` keeps the row.
pub fn linux_drive_from_fixture(row: LinuxDriveFixture<'_>) -> DriveEntry {
    let kind = linux_volume_kind(row.mount_point, row.fs_type);
    let media = media_for_volume(
        kind,
        classify_linux_media(LinuxMediaInput {
            mount_point: row.mount_point,
            fs_type: row.fs_type,
            device_removable: row.device_removable,
            parent_removable: row.parent_removable,
            on_usb: row.on_usb,
        }),
    );
    DriveEntry {
        root: PathBuf::from(row.mount_point),
        label: row.mount_point.to_owned(),
        kind,
        media,
        access: DriveAccess::Unknown,
        total_bytes: row.total_bytes,
        available_bytes: row.available_bytes,
        smb_identity: None,
    }
}

fn linux_volume_kind(mount_point: &str, fs_type: &str) -> VolumeKind {
    if mount_point == "/" {
        VolumeKind::System
    } else if matches!(fs_type, "nfs" | "nfs4" | "cifs") || fs_type.starts_with("smb") {
        VolumeKind::Network
    } else {
        VolumeKind::Local
    }
}

fn linux_media_network_fs(fs_type: &str) -> bool {
    let fs = fs_type.trim();
    // The same set the Linux probe classes as `VolumeKind::Network`; the spec
    // reserves `unknown` for network-kind entries, so a FUSE mount such as
    // sshfs under `/media` follows the local rules.
    matches!(fs, "nfs" | "nfs4" | "cifs") || fs.starts_with("smb")
}

fn linux_mount_on_removable_path(mount_point: &str) -> bool {
    let mount = mount_point.trim_end_matches('/');
    mount == "/media"
        || mount.starts_with("/media/")
        || mount == "/run/media"
        || mount.starts_with("/run/media/")
}

fn macos_volumes_mount(mount_point: &str) -> bool {
    let mount = mount_point.trim_end_matches('/');
    matches!(mount.strip_prefix("/Volumes/"), Some(rest) if !rest.is_empty())
}

/// `IOCTL_STORAGE_QUERY_PROPERTY` from Windows SDK 10.0.19041 `winioctl.h`:
/// `CTL_CODE(FILE_DEVICE_MASS_STORAGE, 0x0500, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
pub const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;

/// Sysfs facts for one block device. `None` means that file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinuxBlockMedia {
    pub device_removable: Option<bool>,
    pub parent_removable: Option<bool>,
    pub on_usb: bool,
}

/// Read `removable` for a `/dev/<name>` source and, for a partition, its parent disk.
///
/// `sysfs_block_root` is `/sys/class/block` in production and a fixture tree in tests.
/// A missing device yields empty facts; it does not panic.
pub fn read_linux_block_media(
    sysfs_block_root: &std::path::Path,
    device_source: &str,
) -> LinuxBlockMedia {
    let Some(name) = block_name_from_dev_source(device_source) else {
        return LinuxBlockMedia::unreadable();
    };
    let device_dir = sysfs_block_root.join(&name);
    LinuxBlockMedia {
        device_removable: read_removable_flag(&device_dir),
        parent_removable: parent_block_name(&name)
            .and_then(|parent| read_removable_flag(&sysfs_block_root.join(parent))),
        on_usb: device_path_text(&device_dir)
            .iter()
            .any(|path| sysfs_path_on_usb(path)),
    }
}

impl LinuxBlockMedia {
    fn unreadable() -> Self {
        Self {
            device_removable: None,
            parent_removable: None,
            on_usb: false,
        }
    }
}

/// `\\.\C:` device path for a drive root, or `None` when `root` is not a letter.
pub fn windows_volume_device_path(root: &str) -> Option<String> {
    let mut chars = root.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() || !root[letter.len_utf8()..].starts_with(':') {
        return None;
    }
    Some(format!("\\\\.\\{}:", letter.to_ascii_uppercase()))
}

/// `STORAGE_DEVICE_DESCRIPTOR.BusType` at byte 28, when `Size` covers it.
pub fn bus_type_from_storage_descriptor(bytes: &[u8]) -> Option<u32> {
    const BUS_OFFSET: usize = 28;
    if bytes.len() < 8 {
        return None;
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let bus_end = u32::try_from(BUS_OFFSET + 4).ok()?;
    if size < bus_end || bytes.len() < BUS_OFFSET + 4 {
        return None;
    }
    Some(u32::from_le_bytes(
        bytes[BUS_OFFSET..BUS_OFFSET + 4].try_into().ok()?,
    ))
}

fn block_name_from_dev_source(source: &str) -> Option<String> {
    let name = source.strip_prefix("/dev/")?;
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some(name.to_owned())
}

fn parent_block_name(name: &str) -> Option<&str> {
    if let Some(rest) = name.strip_prefix("nvme") {
        return named_partition_parent(name, "nvme".len(), rest);
    }
    if let Some(rest) = name.strip_prefix("mmcblk") {
        return named_partition_parent(name, "mmcblk".len(), rest);
    }
    if let Some(rest) = name.strip_prefix("loop") {
        return named_partition_parent(name, "loop".len(), rest);
    }
    let digits = name
        .bytes()
        .rev()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 || digits == name.len() {
        return None;
    }
    let head = &name[..name.len() - digits];
    if head.len() >= 2 && head.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        Some(head)
    } else {
        None
    }
}

fn named_partition_parent<'a>(name: &'a str, prefix_len: usize, rest: &str) -> Option<&'a str> {
    let split = rest.rfind('p')?;
    let part = &rest[split..];
    if part.len() < 2
        || !part.as_bytes()[1..]
            .iter()
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(&name[..prefix_len + split])
}

fn read_removable_flag(device_dir: &std::path::Path) -> Option<bool> {
    let text = std::fs::read_to_string(device_dir.join("removable")).ok()?;
    match text.trim() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn device_path_text(device_dir: &std::path::Path) -> Vec<String> {
    let mut paths = Vec::new();
    if let Ok(target) = std::fs::read_link(device_dir) {
        paths.push(target.to_string_lossy().into_owned());
    }
    if let Ok(target) = std::fs::read_link(device_dir.join("device")) {
        paths.push(target.to_string_lossy().into_owned());
    }
    if let Ok(text) = std::fs::read_to_string(device_dir.join("devpath")) {
        paths.push(text);
    }
    paths
}

fn sysfs_path_on_usb(path: &str) -> bool {
    path.split(['/', '\\']).any(|component| {
        let component = component.trim();
        if component.eq_ignore_ascii_case("usb") {
            return true;
        }
        let lower = component.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("usb") else {
            return false;
        };
        !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
    })
}
