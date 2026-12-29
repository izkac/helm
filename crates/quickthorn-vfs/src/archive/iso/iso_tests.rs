use std::sync::Mutex;

use super::*;

const IMAGE: &[u8] = include_bytes!("../../../fuzz/corpus/iso_list/primary");
const SECTOR: usize = 2048;

#[derive(Default)]
struct CountedImage {
    reads: Mutex<Vec<(u64, usize)>>,
}

impl ArchiveByteSource for CountedImage {
    fn len(&self) -> u64 {
        // Model a large image whose small ISO volume is followed by unrelated data.
        4 * 1024 * 1024 * 1024
    }

    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.reads.lock().unwrap().push((offset, buf.len()));
        let start = offset as usize;
        buf.copy_from_slice(&IMAGE[start..start + buf.len()]);
        Ok(())
    }
}

#[test]
fn iso_reads_only_volume_descriptors_requested_directory_chain_and_member_bytes() {
    let source = Arc::new(CountedImage::default());
    let provider = IsoArchiveProvider::from_source(source.clone()).unwrap();
    let sectors = |indices: &[u64]| {
        indices
            .iter()
            .map(|index| (index * SECTOR as u64, SECTOR))
            .collect::<Vec<_>>()
    };
    assert_eq!(*source.reads.lock().unwrap(), sectors(&[16, 17, 18]));
    source.reads.lock().unwrap().clear();

    let entries: Result<Vec<_>> = provider
        .list(&VPath::parse("/DOCS").unwrap(), ListOptions::default())
        .unwrap()
        .collect();
    assert_eq!(entries.unwrap()[0].name.display(), "README.TXT");
    assert_eq!(*source.reads.lock().unwrap(), sectors(&[19, 20]));
    source.reads.lock().unwrap().clear();

    let path = VPath::parse("/SPLIT.BIN").unwrap();
    let mut handle = provider.read(&path).unwrap();
    assert_eq!(*source.reads.lock().unwrap(), sectors(&[19]));
    source.reads.lock().unwrap().clear();
    assert_eq!(handle.read_to_end().unwrap().len(), SECTOR + 4);
    assert_eq!(
        *source.reads.lock().unwrap(),
        [(29 * SECTOR as u64, SECTOR), (31 * SECTOR as u64, 4)]
    );
}
