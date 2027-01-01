//! Create an archive and publish it only after encoding succeeds.

use crate::error::{Result, VfsError};
use crate::name::VfsName;
use crate::provider::{VfsProvider, WriteOptions};
use crate::vpath::VPath;
use crate::ArchivePassword;

use super::sevenz_pack::encode_sevenz;
use super::sniff::{candidate_kind, ArchiveKind};
use super::tar_pack::stream_tar;

/// One source file to include under `member_name` inside the archive.
#[derive(Debug, Clone, Copy)]
pub struct PackInput<'a> {
    /// Path inside the archive (`a.txt`, `nested/b.txt`, …).
    pub member_name: &'a str,
    /// Absolute path to read from `provider`.
    pub source: &'a VPath,
}

/// Map a destination filename to a packable [`ArchiveKind`].
///
/// Returns `None` for `.rar` and unknown extensions.
pub fn pack_kind_from_name(name: &str) -> Option<ArchiveKind> {
    candidate_kind(name).filter(|kind| is_packable(*kind))
}

fn is_packable(kind: ArchiveKind) -> bool {
    !matches!(kind, ArchiveKind::Rar | ArchiveKind::Iso)
}

/// AES-256 creation options, borrowed for the duration of a pack.
#[derive(Debug, Clone, Copy)]
pub struct PackEncryption<'a> {
    /// Password owned by the caller and cleared when dropped.
    pub password: &'a ArchivePassword,
    /// Also hide file names, where supported.
    pub encrypt_names: bool,
}

/// Publication and encryption options for packing an archive.
#[derive(Debug, Default)]
pub struct PackOptions<'a> {
    /// Options for staging and publishing the destination.
    pub write: WriteOptions,
    /// Optional encryption for the new archive.
    pub encryption: Option<PackEncryption<'a>>,
    /// Store the bytes as they are. The archive is as large as its files.
    pub no_compression: bool,
}

/// Derive archive member names by stripping the common parent of `sources`.
///
/// `/src/a.txt` + `/src/b.txt` → `a.txt`, `b.txt`. Nested files keep their
/// relative path under that parent.
pub fn member_names_for_sources(sources: &[&VPath]) -> Vec<String> {
    if sources.is_empty() {
        return Vec::new();
    }
    let mut prefix_len = sources[0].segments().len().saturating_sub(1);
    for source in &sources[1..] {
        let segs = source.segments();
        let shared = segs
            .iter()
            .zip(sources[0].segments())
            .take_while(|(a, b)| a == b)
            .count();
        // Keep at least the final segment of each source as the member name.
        let max_strip = segs.len().saturating_sub(1);
        prefix_len = prefix_len.min(shared).min(max_strip);
    }
    sources
        .iter()
        .map(|source| {
            source.segments()[prefix_len..]
                .iter()
                .map(VfsName::display)
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect()
}

/// Read sources, encode an archive, and atomically publish at `destination`.
///
/// `interrupt` is polled before each source read and before publish. When it
/// returns `true`, this returns [`VfsError::Other`] with an empty message so
/// callers can map it to an interruption without publishing.
///
/// `progress` receives cumulative member bytes consumed by the packer.
///
/// `write_opts` is forwarded to [`VfsProvider::write`] when opening the staged
/// destination. Callers that may be killed mid-pack must supply a
/// [`WriteOptions::staging_tag`] so recovery can use
/// [`VfsProvider::discard_incomplete`] to remove an orphaned write.
pub fn pack_and_publish(
    provider: &dyn VfsProvider,
    inputs: &[PackInput<'_>],
    destination: &VPath,
    kind: ArchiveKind,
    interrupt: &dyn Fn() -> bool,
    progress: Option<&(dyn Fn(u64) + Sync)>,
    write_opts: WriteOptions,
) -> Result<u64> {
    pack_and_publish_with_proof(
        provider,
        inputs,
        destination,
        kind,
        interrupt,
        progress,
        write_opts,
    )
    .map(|publication| publication.source_bytes)
}

/// Result of packing and publishing one archive without rereading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackPublication {
    /// Total source-member bytes consumed.
    pub source_bytes: u64,
    /// Proof derived by the provider while the archive bytes were published.
    pub proof: Option<crate::MutationProof>,
}

/// Pack and publish while retaining any proof produced by the write sink.
pub fn pack_and_publish_with_proof(
    provider: &dyn VfsProvider,
    inputs: &[PackInput<'_>],
    destination: &VPath,
    kind: ArchiveKind,
    interrupt: &dyn Fn() -> bool,
    progress: Option<&(dyn Fn(u64) + Sync)>,
    write_opts: WriteOptions,
) -> Result<PackPublication> {
    pack_and_publish_with_options(
        provider,
        inputs,
        destination,
        kind,
        interrupt,
        progress,
        PackOptions {
            write: write_opts,
            ..PackOptions::default()
        },
    )
}

/// Encode and publish an archive, with an optional in-memory encryption request.
pub fn pack_and_publish_with_options(
    provider: &dyn VfsProvider,
    inputs: &[PackInput<'_>],
    destination: &VPath,
    kind: ArchiveKind,
    interrupt: &dyn Fn() -> bool,
    progress: Option<&(dyn Fn(u64) + Sync)>,
    options: PackOptions<'_>,
) -> Result<PackPublication> {
    validate_pack(kind, inputs, options.encryption)?;
    if options.no_compression {
        validate_pack_without_compression(kind)?;
    }
    let (writer, source_bytes) = match kind {
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::TarXz
        | ArchiveKind::TarZstd
        | ArchiveKind::TarBzip2 => {
            check_interrupt(interrupt)?;
            let mut writer = provider.write(destination, options.write)?;
            let total = stream_tar(provider, inputs, kind, &mut writer, interrupt, progress)?;
            (writer, total)
        }
        ArchiveKind::Zip => super::zip_pack::stream_zip(
            provider,
            inputs,
            destination,
            interrupt,
            progress,
            options,
        )?,
        ArchiveKind::SevenZ => {
            let (blob, total) = encode_sevenz(provider, inputs, interrupt, progress)?;
            check_interrupt(interrupt)?;
            let mut writer = provider.write(destination, options.write)?;
            for chunk in blob.chunks(64 * 1024) {
                check_interrupt(interrupt)?;
                writer.write_all(chunk)?;
            }
            (writer, total)
        }
        ArchiveKind::Rar | ArchiveKind::Iso => return Err(unsupported_pack(kind)),
    };
    check_interrupt(interrupt)?;
    let publication = writer.finish_with_proof()?;
    Ok(PackPublication {
        source_bytes,
        proof: publication.proof,
    })
}

fn validate_pack(
    kind: ArchiveKind,
    inputs: &[PackInput<'_>],
    encryption: Option<PackEncryption<'_>>,
) -> Result<()> {
    if !is_packable(kind) {
        return Err(unsupported_pack(kind));
    }
    if inputs.is_empty() {
        return Err(VfsError::InvalidInput {
            message: "pack requires at least one member".to_owned(),
        });
    }
    if inputs.iter().any(|input| input.member_name.is_empty()) {
        return Err(VfsError::InvalidInput {
            message: "pack member name must not be empty".to_owned(),
        });
    }
    let Some(encryption) = encryption else {
        return Ok(());
    };
    if encryption.password.expose_secret().is_empty() {
        return Err(VfsError::InvalidInput {
            message: "archive password must not be empty".to_owned(),
        });
    }
    validate_pack_encryption(kind, encryption.encrypt_names)
}

/// Check whether an encryption request can be executed before touching the destination.
pub fn validate_pack_encryption(kind: ArchiveKind, encrypt_names: bool) -> Result<()> {
    let method = match kind {
        ArchiveKind::Zip if !encrypt_names => return Ok(()),
        ArchiveKind::Zip => "ZIP file name encryption",
        // sevenz-rust can silently emit a plain header for small archives.
        ArchiveKind::SevenZ => "7z AES creation",
        _ => "tar archive encryption",
    };
    Err(VfsError::ArchiveEncryptionUnsupported { method })
}

/// Check whether `kind` can hold files without compression.
pub fn validate_pack_without_compression(kind: ArchiveKind) -> Result<()> {
    if matches!(kind, ArchiveKind::Zip | ArchiveKind::Tar) {
        return Ok(());
    }
    Err(VfsError::InvalidInput {
        message: "This format always compresses. Choose .zip or .tar to pack without compression."
            .to_owned(),
    })
}

fn unsupported_pack(kind: ArchiveKind) -> VfsError {
    VfsError::InvalidInput {
        message: format!("pack does not support {kind:?} destinations"),
    }
}

pub(super) fn check_interrupt(interrupt: &dyn Fn() -> bool) -> Result<()> {
    if interrupt() {
        return Err(VfsError::Other {
            message: String::new(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;
    use crate::vpath::VPath;

    fn vp(path: &str) -> VPath {
        VPath::parse(path).expect("valid path")
    }

    #[test]
    fn member_names_strip_common_parent() {
        let a = vp("/src/a.txt");
        let b = vp("/src/b.txt");
        let names = member_names_for_sources(&[&a, &b]);
        assert_eq!(names, vec!["a.txt".to_string(), "b.txt".to_string()]);
    }

    #[test]
    fn member_names_keep_nested_relative_paths() {
        let a = vp("/src/a.txt");
        let b = vp("/src/nested/b.txt");
        let names = member_names_for_sources(&[&a, &b]);
        assert_eq!(names, vec!["a.txt".to_string(), "nested/b.txt".to_string()]);
    }

    #[test]
    fn pack_kind_recognises_compound_and_zip() {
        assert_eq!(pack_kind_from_name("x.tar.gz"), Some(ArchiveKind::TarGz));
        assert_eq!(pack_kind_from_name("x.tgz"), Some(ArchiveKind::TarGz));
        assert_eq!(pack_kind_from_name("x.tar"), Some(ArchiveKind::Tar));
        assert_eq!(pack_kind_from_name("x.zip"), Some(ArchiveKind::Zip));
        assert_eq!(pack_kind_from_name("x.7z"), Some(ArchiveKind::SevenZ));
        assert_eq!(pack_kind_from_name("x.rar"), None);
    }

    #[test]
    fn packed_plain_zip_uses_stored_method_without_data_descriptor_flag() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("hello.txt"), b"hello zip world").unwrap();
        let provider = crate::LocalProvider::new(dir.path().to_path_buf());
        let src = vp("/hello.txt");
        let dst = vp("/out.zip");
        pack_and_publish(
            &provider,
            &[PackInput {
                member_name: "hello.txt",
                source: &src,
            }],
            &dst,
            ArchiveKind::Zip,
            &|| false,
            None,
            WriteOptions::default(),
        )
        .expect("pack zip");

        let bytes = std::fs::read(dir.path().join("out.zip")).unwrap();
        // Local file header signature `PK\x03\x04`.
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        let gp_flag = u16::from_le_bytes([bytes[6], bytes[7]]);
        let method = u16::from_le_bytes([bytes[8], bytes[9]]);
        let uncompressed_len = u32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        assert_eq!(method, 0, "expected Stored (0) compression method");
        assert_eq!(
            gp_flag & 0x0008,
            0,
            "Stored ZIP entry must not set data descriptor bit 3 (breaks forward-only readers)"
        );
        assert_eq!(uncompressed_len, b"hello zip world".len() as u32);
    }
}
