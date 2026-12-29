#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex};

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::FixtureServer;
use quickthorn_vfs::{
    FastCopyOptions, FastCopyProgress, ListOptions, LocalProvider, VPath, VfsProvider, WriteHandle,
    WriteOptions, WriteSink,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    provider
        .read(path)
        .expect("open published file")
        .read_to_end()
        .expect("read published file")
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_streamed_write_returns_a_matching_proof_that_a_same_size_edit_invalidates() {
    let root = tempfile::tempdir().expect("temporary local root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let path = vp("/proof.txt");
    let original = b"first bytes";
    let changed = b"other bytes";
    assert_eq!(original.len(), changed.len(), "fixture must keep its size");

    let mut handle = provider
        .write(
            &path,
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .expect("open streamed write");
    handle
        .write_all(&original[..4])
        .expect("stream original prefix");
    handle
        .write_all(&original[4..])
        .expect("stream original suffix");
    let publication = handle.finish_with_proof().expect("publish with proof");
    let proof = publication.proof.expect("local write proof");

    assert_eq!(
        proof,
        provider
            .capture_mutation_proof(&path)
            .expect("capture current proof"),
        "the streamed proof must use the provider's exact file-proof scheme"
    );

    let mut replacement = provider
        .write(&path, WriteOptions::default())
        .expect("open same-size replacement");
    replacement
        .write_all(changed)
        .expect("stream changed bytes");
    replacement.finish().expect("publish changed bytes");
    assert!(
        !provider
            .mutation_proof_matches(&path, &proof)
            .expect("compare old proof"),
        "a same-size later edit must invalidate the publication proof"
    );
}

#[test]
fn fake_vfs_streamed_write_returns_its_exact_post_publication_proof() {
    let provider = FakeVfs::empty();
    let path = vp("/fake-proof.bin");
    let mut handle = provider
        .write(&path, WriteOptions::default())
        .expect("open fake write");
    handle
        .write_all(b"deterministic fake bytes")
        .expect("stream fake bytes");

    let publication = handle.finish_with_proof().expect("publish fake write");
    assert_eq!(
        publication.proof,
        Some(
            provider
                .capture_mutation_proof(&path)
                .expect("capture fake proof")
        )
    );
}

#[test]
fn sftp_reconnect_publishes_exact_bytes_without_claiming_an_undo_proof() {
    let prefix = b"proof-prefix-AAAA";
    let suffix = b"proof-suffix-BBBB";
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();
    let path = vp("/remote-proof.bin");
    let mut handle = provider
        .write(&path, WriteOptions::default())
        .expect("open remote write");
    handle.write_all(prefix).expect("write confirmed prefix");

    server.disconnect_clients();
    handle
        .write_all(suffix)
        .expect("reconnect and write suffix once");
    let publication = handle
        .finish_with_proof()
        .expect("publish remote write with proof");

    assert_eq!(publication.proof, None);
    let mut expected = prefix.to_vec();
    expected.extend_from_slice(suffix);
    assert_eq!(read_all(&provider, &path), expected);
}

#[test]
fn legacy_finish_still_publishes_normally() {
    let provider = FakeVfs::empty();
    let path = vp("/legacy-finish.txt");
    let mut handle = provider
        .write(&path, WriteOptions::default())
        .expect("open fake write");
    handle.write_all(b"legacy API").expect("stream bytes");

    handle.finish().expect("legacy finish publishes");

    assert_eq!(read_all(&provider, &path), b"legacy API");
    let names: Vec<String> = provider
        .list(&vp("/"), ListOptions::default())
        .expect("list root")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    assert_eq!(names, vec!["legacy-finish.txt".to_owned()]);
}

struct DefaultProofSink {
    accepted: Vec<u8>,
    published: Arc<Mutex<Option<Vec<u8>>>>,
}

impl WriteSink for DefaultProofSink {
    fn write_chunk(&mut self, buf: &[u8]) -> quickthorn_vfs::Result<usize> {
        let accepted = buf.len().min(3);
        self.accepted.extend_from_slice(&buf[..accepted]);
        Ok(accepted)
    }

    fn finish(&mut self) -> quickthorn_vfs::Result<()> {
        *self.published.lock().expect("publication recorder") = Some(self.accepted.clone());
        Ok(())
    }

    fn abandon(&mut self) {}
}

#[test]
fn a_custom_sink_gets_a_no_proof_default_without_changing_its_finish_method() {
    let published = Arc::new(Mutex::new(None));
    let sink = DefaultProofSink {
        accepted: Vec::new(),
        published: Arc::clone(&published),
    };
    let mut handle = WriteHandle::new(Box::new(sink));
    handle
        .write_all(b"short accepts are counted once")
        .expect("drive short accepts");

    let result = handle
        .finish_with_proof()
        .expect("default proof-aware finish");

    assert_eq!(result.proof, None);
    assert_eq!(
        published.lock().expect("publication recorder").as_deref(),
        Some(b"short accepts are counted once".as_slice())
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[test]
fn platform_fast_copy_reports_no_proof_without_rereading_the_destination() {
    let root = tempfile::tempdir().expect("temporary local root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    assert!(provider.capabilities().fast_copy);
    let source = vp("/source.bin");
    let dest = vp("/dest.bin");
    let bytes = b"platform fast copy bytes";
    let mut source_write = provider
        .write(&source, WriteOptions::default())
        .expect("open source write");
    source_write.write_all(bytes).expect("write source");
    source_write.finish().expect("publish source");

    let mut on_segment = |_progress: FastCopyProgress| true;
    let report = provider
        .fast_copy(&source, &dest, FastCopyOptions::default(), &mut on_segment)
        .expect("fast copy");

    assert_eq!(report.proof, None);
    assert_eq!(report.bytes_copied, bytes.len() as u64);
    assert_eq!(read_all(&provider, &dest), bytes);
}

#[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
#[test]
fn local_streamed_proof_opens_and_reads_the_published_path_zero_times() {
    let root = tempfile::tempdir().expect("temporary local root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let path = vp("/no-reread.bin");
    let mut handle = provider
        .write(
            &path,
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .expect("open streamed write");
    handle
        .write_all(b"proof comes from accepted staging bytes")
        .expect("stream bytes");
    LocalProvider::reset_proof_io_test_counts();

    let publication = handle.finish_with_proof().expect("publish with proof");

    assert!(publication.proof.is_some());
    assert_eq!(
        LocalProvider::proof_io_test_counts(),
        (0, 0),
        "proof publication must not open or read the destination path"
    );
}

#[cfg(all(debug_assertions, any(target_os = "linux", windows)))]
#[test]
fn post_publication_edit_never_becomes_the_streamed_proof_or_a_failed_write() {
    let root = tempfile::tempdir().expect("temporary local root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let path = vp("/post-publish-race.bin");
    let real = root.path().join("post-publish-race.bin");
    let streamed = b"streamed bytes";
    let external = b"external bytes";
    assert_eq!(
        streamed.len(),
        external.len(),
        "race fixture keeps its size"
    );
    let mut handle = provider
        .write(
            &path,
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .expect("open streamed write");
    handle.write_all(streamed).expect("stream original bytes");
    LocalProvider::set_post_publish_test_hook(Some(Box::new(move || {
        std::fs::write(&real, external).expect("external edit after rename");
    })));

    let publication = handle
        .finish_with_proof()
        .expect("visible publication must remain successful");
    LocalProvider::set_post_publish_test_hook(None);

    assert_eq!(read_all(&provider, &path), external);
    assert_ne!(
        publication.proof,
        Some(
            provider
                .capture_mutation_proof(&path)
                .expect("capture external edit proof")
        ),
        "streamed proof must never claim the later external bytes"
    );
}
