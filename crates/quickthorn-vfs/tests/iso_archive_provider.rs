use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_vfs::{
    open_archive_provider, sniff_archive, Capabilities, FileType, Metadata, ReadHandle, ReadSource,
    Result, VPath, VfsProvider,
};

const NON_LOCAL_CAP: u64 = 128 * 1024 * 1024;
const SNIFF_LEN: usize = 32774;

#[test]
fn iso_oversized_non_local_mount_refuses_after_sniff() {
    let count = Arc::new(AtomicUsize::new(0));
    let parent = Arc::new(LargeNonLocalImage(count.clone()));
    let path = VPath::parse("/large.iso").unwrap();
    let kind = sniff_archive(parent.as_ref(), &path).unwrap();
    let Err(error) = open_archive_provider(parent, path, kind) else {
        panic!("oversized non-local ISO mounted");
    };
    assert_eq!(
        error,
        quickthorn_vfs::VfsError::ArchiveNeedsLocalFile {
            size: NON_LOCAL_CAP + 1,
            cap: NON_LOCAL_CAP
        }
    );
    assert_eq!(count.load(Ordering::Relaxed), SNIFF_LEN);
}

struct LargeNonLocalImage(Arc<AtomicUsize>);

impl VfsProvider for LargeNonLocalImage {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            metadata: true,
            ..Capabilities::default()
        }
    }

    fn metadata(&self, _: &VPath) -> Result<Metadata> {
        Ok(Metadata {
            size: NON_LOCAL_CAP + 1,
            file_type: FileType::File,
            attributes: Default::default(),
            object_identity: None,
            is_hidden: false,
            mtime: None,
            extras: None,
        })
    }

    fn read(&self, _: &VPath) -> Result<ReadHandle> {
        Ok(ReadHandle::new(Box::new(SniffPrefix(self.0.clone()))))
    }
}

struct SniffPrefix(Arc<AtomicUsize>);

impl ReadSource for SniffPrefix {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        assert_eq!(self.0.fetch_add(buf.len(), Ordering::Relaxed), 0);
        assert_eq!(
            buf.len(),
            SNIFF_LEN,
            "mount attempted to read beyond the sniff"
        );
        buf.fill(0);
        buf[SNIFF_LEN - 5..].copy_from_slice(b"CD001");
        Ok(buf.len())
    }
}

const PRIMARY: &[u8] = include_bytes!("../fuzz/corpus/iso_list/primary");
const JOLIET: &[u8] = include_bytes!("../fuzz/corpus/iso_list/joliet");
const UDF: &[u8] = include_bytes!("../fuzz/corpus/iso_list/udf_bridge");

fn mount(
    bytes: &[u8],
) -> std::result::Result<Arc<dyn VfsProvider + Send + Sync>, Box<dyn std::error::Error>> {
    let path = VPath::parse("/disc.iso")?;
    let parent = Arc::new(
        quickthorn_testkit::FakeVfs::builder()
            .file_with_content("/disc.iso", bytes.to_vec())
            .build(),
    );
    let kind = sniff_archive(parent.as_ref(), &path)?;
    Ok(open_archive_provider(parent, path, kind)?)
}

#[test]
fn iso_mount_prefers_joliet_and_streams_visible_and_hidden_members() {
    use quickthorn_vfs::{DeleteMode, ListOptions, RenameOptions, VfsError, WriteOptions};

    let primary = mount(PRIMARY).unwrap();
    let primary_path = VPath::parse("/DOCS/README.TXT").unwrap();
    assert_eq!(
        primary.read(&primary_path).unwrap().read_to_end().unwrap(),
        b"hello from ISO\n",
    );
    let joliet = mount(JOLIET).unwrap();
    let root = VPath::root();
    let entries: Vec<_> = joliet
        .list(&root, ListOptions::default())
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(entries
        .iter()
        .any(|entry| entry.name.display() == "Dökumente"));
    let hidden = entries
        .iter()
        .find(|entry| entry.name.display() == "Hidden.txt")
        .unwrap();
    assert!(hidden.metadata.is_hidden);
    assert_eq!(hidden.metadata.mtime, Some(1_704_177_000));

    let path = VPath::parse("/Dökumente/Read me first.txt").unwrap();
    assert_eq!(
        joliet.read(&path).unwrap().read_to_end().unwrap(),
        b"hello from ISO\n"
    );
    let split = VPath::parse("/Split.bin").unwrap();
    assert_eq!(joliet.metadata(&split).unwrap().size, 2052);
    let mut handle = joliet.read(&split).unwrap();
    assert_eq!(handle.remaining_bytes(), Some(2052));
    let mut first = [0; 2046];
    assert_eq!(handle.read(&mut first).unwrap(), first.len());
    assert_eq!(first, [b'A'; 2046]);
    assert_eq!(handle.read_to_end().unwrap(), b"AAtail");

    assert!(matches!(
        joliet.write(&path, WriteOptions::default()),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        joliet.mkdir(&path),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        joliet.delete(&path, DeleteMode::Recursive),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        joliet.rename(&path, &split, RenameOptions::default()),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        joliet.watch(&root),
        Err(VfsError::Unsupported { .. })
    ));
    let caps = joliet.capabilities();
    assert!(caps.list && caps.metadata && caps.read);
    assert!(!(caps.write || caps.mkdir || caps.delete || caps.rename || caps.watch));

    assert!(mount(UDF)
        .unwrap()
        .archive_index_status()
        .is_some_and(|status| status.udf_present));
    assert!(!joliet.archive_index_status().unwrap().udf_present);
}

#[test]
fn iso_local_path_seeks_without_reading_the_image_through_the_parent() {
    use quickthorn_vfs::ListOptions;
    use std::{fs, path::PathBuf};

    struct SeekableParent {
        path: PathBuf,
        reads: Arc<AtomicUsize>,
    }

    impl VfsProvider for SeekableParent {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                read: true,
                ..Capabilities::default()
            }
        }

        fn read(&self, _: &VPath) -> Result<ReadHandle> {
            Ok(ReadHandle::new(Box::new(SniffPrefix(self.reads.clone()))))
        }

        fn to_os_path(&self, _: &VPath) -> Result<PathBuf> {
            Ok(self.path.clone())
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("disc.iso");
    fs::write(&path, PRIMARY).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(NON_LOCAL_CAP + 1)
        .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let parent = Arc::new(SeekableParent {
        path,
        reads: reads.clone(),
    });
    let image = VPath::parse("/disc.iso").unwrap();
    let kind = sniff_archive(parent.as_ref(), &image).unwrap();
    let provider = open_archive_provider(parent, image, kind).unwrap();
    assert_eq!(
        provider
            .list(&VPath::root(), ListOptions::default())
            .unwrap()
            .count(),
        4
    );
    assert_eq!(reads.load(Ordering::Relaxed), SNIFF_LEN);
}

#[test]
fn iso_refuses_directories_above_the_record_cap_without_a_partial_listing() {
    use quickthorn_vfs::{ListOptions, VfsError};

    const SECTOR: usize = 2048;
    const OLD_ROOT: usize = 19 * SECTOR;
    const ROOT_BLOCK: usize = 32;
    const RECORD_CAP: usize = 65_536;
    let mut image = PRIMARY.to_vec();
    let mut record = OLD_ROOT;
    for _ in 0..3 {
        record += usize::from(image[record]);
    }
    let file = image[record..record + usize::from(image[record])].to_vec();
    let per_sector = SECTOR / file.len();
    let first_sector_capacity = (SECTOR - 68) / file.len();
    let root_sectors = 1 + (RECORD_CAP - 1 - first_sector_capacity).div_ceil(per_sector);
    let sectors = ROOT_BLOCK + root_sectors;
    image.resize(sectors * SECTOR, 0);

    fn write_both(bytes: &mut [u8], offset: usize, value: usize) {
        bytes[offset..offset + 4].copy_from_slice(&(value as u32).to_le_bytes());
        bytes[offset + 4..offset + 8].copy_from_slice(&(value as u32).to_be_bytes());
    }

    write_both(&mut image, 16 * SECTOR + 80, sectors);
    write_both(&mut image, 16 * SECTOR + 158, ROOT_BLOCK);
    write_both(&mut image, 16 * SECTOR + 166, root_sectors * SECTOR);
    let root = ROOT_BLOCK * SECTOR;
    image.copy_within(OLD_ROOT..OLD_ROOT + 68, root);
    for record in [root, root + 34] {
        write_both(&mut image, record + 2, ROOT_BLOCK);
        write_both(&mut image, record + 10, root_sectors * SECTOR);
    }
    for index in 0..RECORD_CAP - 1 {
        let start = if index < first_sector_capacity {
            root + 68 + index * file.len()
        } else {
            let index = index - first_sector_capacity;
            root + (1 + index / per_sector) * SECTOR + (index % per_sector) * file.len()
        };
        image[start..start + file.len()].copy_from_slice(&file);
    }

    let provider = mount(&image).unwrap();
    assert_eq!(
        provider
            .list(&VPath::root(), ListOptions::default())
            .unwrap_err(),
        VfsError::ArchiveIndexLimit {
            limit: "ISO directory records",
            max: RECORD_CAP,
        }
    );
}
