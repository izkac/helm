use super::*;
use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

struct Bytes {
    bytes: Arc<[u8]>,
    opens: AtomicUsize,
    largest_request: Arc<AtomicUsize>,
    bytes_read: Arc<AtomicUsize>,
}

struct Source {
    bytes: Arc<[u8]>,
    offset: usize,
    largest_request: Arc<AtomicUsize>,
    bytes_read: Arc<AtomicUsize>,
}

impl VfsProvider for Bytes {
    fn capabilities(&self) -> crate::Capabilities {
        crate::Capabilities {
            read: true,
            metadata: true,
            ..Default::default()
        }
    }

    fn metadata(&self, _: &VPath) -> Result<Metadata> {
        Ok(entry_metadata(
            false,
            false,
            self.bytes.len() as u64,
            Some(1),
        ))
    }

    fn read(&self, _: &VPath) -> Result<ReadHandle> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        Ok(ReadHandle::new(Box::new(Source {
            bytes: Arc::clone(&self.bytes),
            offset: 0,
            largest_request: Arc::clone(&self.largest_request),
            bytes_read: Arc::clone(&self.bytes_read),
        })))
    }
}

impl ReadSource for Source {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.largest_request.fetch_max(buf.len(), Ordering::Relaxed);
        let count = buf.len().min(self.bytes.len() - self.offset);
        buf[..count].copy_from_slice(&self.bytes[self.offset..self.offset + count]);
        self.offset += count;
        self.bytes_read.fetch_add(count, Ordering::Relaxed);
        Ok(count)
    }
}

fn fixture(writer: impl Write, size: u64) {
    let mut tar = tar::Builder::new(writer);
    for name in ["one", "two", "three"] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(size);
        tar.append_data(&mut header, name, io::repeat(b'x').take(size))
            .unwrap();
    }
    tar.finish().unwrap();
}

fn source(bytes: Vec<u8>) -> Arc<Bytes> {
    Arc::new(Bytes {
        bytes: bytes.into(),
        opens: AtomicUsize::default(),
        largest_request: Arc::default(),
        bytes_read: Arc::default(),
    })
}

#[test]
fn tar_index_cap_failure_publishes_no_members() {
    let mut bytes = Vec::new();
    fixture(&mut bytes, 1);
    let parent: Arc<dyn VfsProvider + Send + Sync> = source(bytes);
    for (limits, expected) in [
        (
            Limits {
                members: 2,
                bytes: 4096,
            },
            "members",
        ),
        (
            Limits {
                members: 3,
                bytes: 4,
            },
            "bytes",
        ),
    ] {
        let cache = Cache {
            limits,
            ..Cache::default()
        };
        let path = VPath::root();
        let error = cache.get(&parent, &path, ArchiveKind::Tar, None).err();
        assert!(
            matches!(error, Some(VfsError::ArchiveIndexLimit { limit, .. }) if limit == expected)
        );
        assert!(!cache.status().unwrap().building);
        let current = cache.current.lock().unwrap();
        assert!(current
            .as_ref()
            .unwrap()
            .result
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .is_err());
    }
}

#[test]
fn tar_bzip2_cursor_decodes_in_order_to_each_member_end() {
    let size = 2 * CHUNK as u64;
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    fixture(&mut encoder, size);
    let input = source(encoder.finish().unwrap());
    let parent: Arc<dyn VfsProvider + Send + Sync> = input.clone();
    let cache = Cache::default();
    let path = VPath::root();
    let kind = ArchiveKind::TarBzip2;
    let (index, build) = cache.get(&parent, &path, kind, None).unwrap();
    assert_eq!(input.opens.load(Ordering::Relaxed), 1);
    for (position, name) in ["one", "two", "three"].into_iter().enumerate() {
        let member = member(&index, &path, name).unwrap();
        let mut handle = read(
            build.clone(),
            parent.clone(),
            path.clone(),
            kind,
            member,
            None,
        )
        .unwrap();
        let mut buffer = vec![0; CHUNK];
        let mut total = 0;
        loop {
            let count = handle.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            assert!(buffer[..count].iter().all(|&byte| byte == b'x'));
            total += count as u64;
        }
        assert_eq!(total, size);
        let cursor = build.cursor.lock().unwrap();
        assert_eq!(
            cursor.as_ref().unwrap().position,
            (position as u64 + 1) * (size + 512)
        );
        assert_eq!(input.opens.load(Ordering::Relaxed), 2);
    }
    assert!(input.largest_request.load(Ordering::Relaxed) <= CHUNK);
}

#[test]
fn tar_index_one_cancelled_lease_keeps_the_other_waiter_live() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = cancelled.clone();
    let first = Arc::new(Lease {
        cancel: Some(Arc::new(move || flag.load(Ordering::Acquire))),
    });
    let second = Arc::new(Lease { cancel: None });
    let mut waiters = Waiters {
        leases: vec![Arc::downgrade(&first), Arc::downgrade(&second)],
        ..Default::default()
    };
    cancelled.store(true, Ordering::Release);
    assert!(waiters.has_waiters());
    assert_eq!(waiters.leases.len(), 1);
    drop(second);
    assert!(!waiters.has_waiters());
}

struct PanickingOnce {
    bytes: Arc<Bytes>,
    release: Mutex<Option<Receiver<()>>>,
}

impl VfsProvider for PanickingOnce {
    fn capabilities(&self) -> crate::Capabilities {
        self.bytes.capabilities()
    }

    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        self.bytes.metadata(path)
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        let release = self.release.lock().unwrap().take();
        if let Some(release) = release {
            release.recv().unwrap();
            panic!("synthetic index worker panic");
        }
        self.bytes.read(path)
    }
}

#[test]
fn tar_index_worker_exit_wakes_all_waiters_and_can_retry() {
    let mut bytes = Vec::new();
    fixture(&mut bytes, 1);
    let (release, gate) = mpsc::channel();
    let parent: Arc<dyn VfsProvider + Send + Sync> = Arc::new(PanickingOnce {
        bytes: source(bytes),
        release: Mutex::new(Some(gate)),
    });
    let cache = Arc::new(Cache::default());
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, receive) = mpsc::channel();
    let deadline = Duration::from_secs(5);
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let (parent, cache, cancel, send) =
                (parent.clone(), cache.clone(), cancel.clone(), send.clone());
            std::thread::spawn(move || {
                let result = cache.get(
                    &parent,
                    &VPath::root(),
                    ArchiveKind::Tar,
                    Some(Arc::new(move || cancel.load(Ordering::Acquire))),
                );
                send.send(result.err()).unwrap();
            })
        })
        .collect();
    drop(send);

    let start = Instant::now();
    let joined = loop {
        let slot = cache.current.lock().unwrap();
        if slot
            .as_ref()
            .is_some_and(|build| build.waiters.lock().unwrap().leases.len() == 2)
        {
            break true;
        }
        drop(slot);
        if start.elapsed() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    release.send(()).unwrap();
    let results: std::result::Result<Vec<_>, _> =
        (0..2).map(|_| receive.recv_timeout(deadline)).collect();
    cancel.store(true, Ordering::Release);
    for thread in threads {
        thread.join().unwrap();
    }

    assert!(joined, "both readers must wait on the same build");
    for result in results.expect("both waiters must return after the worker exits") {
        assert!(
            matches!(
                result,
                Some(VfsError::Io { message }) if message.contains("tar index worker")
            ),
            "both waiters must receive the typed worker failure"
        );
    }
    assert!(!cache.status().unwrap().building);
    let (index, _) = cache
        .get(&parent, &VPath::root(), ArchiveKind::Tar, None)
        .unwrap();
    assert_eq!(index.len(), 3);
}

#[test]
fn tar_gzip_index_discards_large_payload_in_bounded_chunks() {
    let size = 4 * CHUNK as u64;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    fixture(&mut encoder, size);
    let parent = source(encoder.finish().unwrap());
    let path = VPath::root();
    let mut decoder = Cursor::open(
        parent.as_ref(),
        &path,
        ArchiveKind::TarGz,
        Arc::default(),
        None,
    )
    .unwrap();
    let members = tar_headers::index(&mut decoder, Limits::default(), "/", |_| {}).unwrap();
    assert_eq!(members.len(), 3);
    assert_eq!(decoder.position, 3 * (size + 512) + 1024);
    assert_eq!(decoder.largest_read, CHUNK);
    let retained = members.capacity() * std::mem::size_of::<Member>()
        + members.iter().map(|member| member.key.len()).sum::<usize>();
    assert!(retained <= CHUNK);
}

#[test]
fn tar_gzip_provider_streams_64_mib_member_from_one_gib_archive() {
    const SIZE: u64 = 64 * 1024 * 1024;
    const SEGMENT: u64 = 4 * 1024 * 1024;
    const MEMBERS: u8 = 16;
    // Concatenate ordinary gzip streams to reuse the compressed runs. This still
    // requires decoding the full GiB, without encoding or storing it in the test.
    fn gzip(mut bytes: impl Read) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        io::copy(&mut bytes, &mut encoder).unwrap();
        encoder.finish().unwrap()
    }

    let filler = gzip(io::repeat(0).take(SEGMENT));
    let target = gzip(io::repeat(1).take(SEGMENT));
    let mut compressed = vec![0; 8 * 1024 * 1024];
    let mut sink = io::Cursor::new(compressed.as_mut_slice());
    for member in 0..MEMBERS {
        let mut header = tar::Header::new_ustar();
        header.set_path(format!("member-{member}")).unwrap();
        header.set_mode(0o644);
        header.set_size(SIZE);
        header.set_cksum();
        sink.write_all(&gzip(header.as_bytes().as_slice())).unwrap();
        let segment = if member == 1 { &target } else { &filler };
        for _ in 0..SIZE / SEGMENT {
            sink.write_all(segment).unwrap();
        }
    }
    sink.write_all(&gzip([0; 1024].as_slice())).unwrap();
    let compressed_size = sink.position() as usize;
    compressed.truncate(compressed_size);
    let input = source(compressed);
    let provider = crate::TarArchiveProvider::new(input.clone(), VPath::root(), ArchiveKind::TarGz);
    let member = VPath::parse("/member-1").unwrap();

    let mut handle = provider.read(&member).unwrap();
    let status = provider.archive_index_status().unwrap();
    assert_eq!(status.members_found, usize::from(MEMBERS));
    assert!(!status.building);
    assert_eq!(status.compressed_bytes, compressed_size as u64);
    assert_eq!(input.opens.load(Ordering::Relaxed), 2);
    let bytes_after_open = input.bytes_read.load(Ordering::Relaxed);
    assert!((compressed_size..=compressed_size + CHUNK).contains(&bytes_after_open));

    let mut buffer = vec![0; 2 * CHUNK];
    let mut total = 0;
    loop {
        let count = handle.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        assert!(count <= CHUNK);
        assert!(buffer[..count].iter().all(|&byte| byte == 1));
        total += count as u64;
    }
    assert_eq!(total, SIZE);
    assert_eq!(input.opens.load(Ordering::Relaxed), 2);
    assert!(input.largest_request.load(Ordering::Relaxed) <= CHUNK);
    let member_source_bytes = input.bytes_read.load(Ordering::Relaxed) - compressed_size;
    assert!((1..compressed_size / 4).contains(&member_source_bytes));
}
