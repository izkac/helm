//! Read-only integrity checks. Member results are delivered as they become available.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};

use sevenz_rust::{Archive as SevenZArchive, BlockDecoder};
use zip::{result::ZipError, ZipArchive};

use crate::{ReadHandle, VPath, VfsError, VfsProvider};

use super::password::{sevenz_secret, zip_method, BulkPassword};
use super::sniff::ArchiveKind;
use super::{ArchiveAccess, ArchiveEncryptionMethod, ArchivePasswordScope};

const CHUNK_SIZE: usize = 64 * 1024;

/// A failed integrity check for a member or archive container.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
pub enum ArchiveVerifyFailure {
    #[error("corrupt archive data: {0}")]
    Corrupt(String),
    #[error("archive data requires a password")]
    Encrypted,
    #[error("unsupported archive data: {0}")]
    Unsupported(String),
    #[error("unreadable archive data: {0}")]
    Unreadable(String),
}

/// Why verification stopped before it could finish walking the archive.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArchiveVerifyError {
    #[error("archive verification cancelled")]
    Cancelled,
    #[error(transparent)]
    Failure(#[from] ArchiveVerifyFailure),
    #[error(transparent)]
    Vfs(#[from] VfsError),
}

type MemberResult = Result<(), ArchiveVerifyFailure>;

/// Verify archive headers and stream member contents without writing to disk.
///
/// `progress` receives byte increments for decompressed member data.
/// `member` receives the original stored name and either success or a typed
/// failure. The caller must check the member results for failures even when
/// the walk returns successfully. A broken streaming member can end the walk.
/// Container failures without a member
/// name are returned directly. The caller owns any result retention and path
/// policy. Cancellation is polled before members and before each bounded read.
///
/// TAR and TAR.GZ stream directly from the provider. ZIP and 7z read a
/// seekable OS file when the provider has one and otherwise buffer the
/// compressed archive. RAR testing is unsupported.
pub fn verify_archive(
    provider: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    is_cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    member: &mut dyn FnMut(&str, MemberResult),
) -> Result<(), ArchiveVerifyError> {
    verify_archive_with_access(provider, path, kind, is_cancelled, progress, member, None)
}

/// Verify members with the job's session credentials and skip policy.
pub fn verify_archive_with_access(
    provider: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    is_cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    member: &mut dyn FnMut(&str, MemberResult),
    access: Option<&ArchiveAccess>,
) -> Result<(), ArchiveVerifyError> {
    let absolute = path;
    let backing = provider.archive_backing_file(path);
    let (provider, path) = backing
        .as_ref()
        .map_or((provider, path), |(parent, relative)| {
            (parent.as_ref() as &dyn VfsProvider, relative)
        });
    let cancelled = Cell::new(false);
    let poll = || {
        if !cancelled.get() && is_cancelled() {
            cancelled.set(true);
        }
        cancelled.get()
    };
    let mut verify = Verifier {
        poll: &poll,
        progress,
        member,
        password: access.map(|access| access.for_archive(provider, path, absolute)),
    };
    verify.check()?;
    let result = match kind {
        ArchiveKind::Zip => verify_zip_source(provider, path, &mut verify),
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::TarXz
        | ArchiveKind::TarZstd
        | ArchiveKind::TarBzip2 => verify_tar_source(provider, path, kind, &mut verify),
        ArchiveKind::Iso => {
            Err(ArchiveVerifyFailure::Unsupported("archive format integrity testing".into()).into())
        }
        ArchiveKind::SevenZ => verify_sevenz_source(provider, path, &mut verify),
        ArchiveKind::Rar => {
            Err(ArchiveVerifyFailure::Unsupported("RAR integrity testing".to_owned()).into())
        }
    };
    if cancelled.get() {
        return Err(ArchiveVerifyError::Cancelled);
    }
    result
}

struct Verifier<'a> {
    poll: &'a dyn Fn() -> bool,
    progress: &'a mut dyn FnMut(u64),
    member: &'a mut dyn FnMut(&str, MemberResult),
    password: Option<BulkPassword<'a>>,
}

impl Verifier<'_> {
    fn check(&self) -> Result<(), ArchiveVerifyError> {
        if (self.poll)() {
            return Err(ArchiveVerifyError::Cancelled);
        }
        Ok(())
    }

    fn drain(
        &mut self,
        stream: &mut dyn Read,
        expected: Option<u64>,
    ) -> Result<(), ArchiveVerifyError> {
        let mut buffer = [0; CHUNK_SIZE];
        let mut bytes = 0u64;
        loop {
            self.check()?;
            let count = stream.read(&mut buffer).map_err(stream_failure)? as u64;
            if count == 0 {
                break;
            }
            bytes = bytes.saturating_add(count);
            if let Some(size) = expected {
                (self.progress)(count);
                if bytes > size {
                    return Err(member_size_error(size, bytes));
                }
            }
        }
        match expected {
            Some(size) if bytes != size => Err(member_size_error(size, bytes)),
            _ => Ok(()),
        }
    }

    fn report(
        &mut self,
        name: &str,
        result: Result<(), ArchiveVerifyError>,
    ) -> Result<bool, ArchiveVerifyError> {
        self.check()?;
        let status = match result {
            Ok(()) => Ok(()),
            Err(ArchiveVerifyError::Failure(failure)) => Err(failure),
            Err(error) => return Err(error),
        };
        let verified = status.is_ok();
        (self.member)(name, status);
        Ok(verified)
    }
}

fn member_size_error(expected: u64, read: u64) -> ArchiveVerifyError {
    ArchiveVerifyFailure::Corrupt(format!("member declares {expected} bytes, decoded {read}"))
        .into()
}

fn stream_failure(err: io::Error) -> ArchiveVerifyFailure {
    if err.raw_os_error().is_some() || err.get_ref().is_some_and(|inner| inner.is::<VfsError>()) {
        ArchiveVerifyFailure::Unreadable(err.to_string())
    } else {
        ArchiveVerifyFailure::Corrupt(err.to_string())
    }
}

struct ProviderRead<'a> {
    handle: ReadHandle,
    poll: &'a dyn Fn() -> bool,
}

impl Read for ProviderRead<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if (self.poll)() {
            // Read adapters retry Interrupted. Return a terminal error instead.
            return Err(io::Error::other("archive verification cancelled"));
        }
        let len = buffer.len().min(CHUNK_SIZE);
        self.handle
            .read(&mut buffer[..len])
            .map_err(io::Error::other)
    }
}

fn open_source<'a>(
    provider: &dyn VfsProvider,
    path: &VPath,
    poll: &'a dyn Fn() -> bool,
) -> Result<ProviderRead<'a>, ArchiveVerifyFailure> {
    let handle = provider
        .read(path)
        .map_err(|err| ArchiveVerifyFailure::Unreadable(err.to_string()))?;
    Ok(ProviderRead { handle, poll })
}

fn read_compressed(
    provider: &dyn VfsProvider,
    path: &VPath,
    poll: &dyn Fn() -> bool,
) -> Result<Vec<u8>, ArchiveVerifyError> {
    let mut bytes = Vec::new();
    open_source(provider, path, poll)?
        .read_to_end(&mut bytes)
        .map_err(stream_failure)?;
    Ok(bytes)
}

fn verify_zip_source(
    provider: &dyn VfsProvider,
    path: &VPath,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    if let Ok(os_path) = provider.to_os_path(path) {
        let file =
            File::open(os_path).map_err(|err| ArchiveVerifyFailure::Unreadable(err.to_string()))?;
        verify_zip(file, verify)
    } else {
        let bytes = read_compressed(provider, path, verify.poll)?;
        verify_zip(Cursor::new(bytes), verify)
    }
}

fn verify_zip(
    reader: impl Read + Seek,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    let mut archive = ZipArchive::new(reader).map_err(zip_failure)?;
    for index in 0..archive.len() {
        verify.check()?;
        let name = archive.name_for_index(index).unwrap_or_default().to_owned();
        let method = if verify.password.is_some() {
            match archive.by_index_raw(index) {
                Ok(file) if file.encrypted() => Some(zip_method(&file)),
                _ => None,
            }
        } else {
            None
        };
        let outcome = match (method, verify.password.as_ref()) {
            (Some(method), Some(access)) if !access.skip() => {
                let password = access.get(ArchivePasswordScope::Members, method)?;
                match super::zip_password::authenticate(&mut archive, index, &password, verify.poll)
                {
                    Ok(true) => {}
                    Ok(false) => return Err(reject_password(verify, &password, method)),
                    Err(_) if (verify.poll)() => return Err(ArchiveVerifyError::Cancelled),
                    Err(error) => {
                        verify.report(&name, Err(stream_failure(error).into()))?;
                        continue;
                    }
                }
                let result =
                    match archive.by_index_decrypt(index, password.expose_secret().as_bytes()) {
                        Ok(mut entry) => {
                            let size = entry.size();
                            verify.drain(&mut entry, Some(size))
                        }
                        Err(ZipError::InvalidPassword) => {
                            return Err(reject_password(verify, &password, method));
                        }
                        Err(error) => Err(zip_failure(error).into()),
                    };
                if matches!(
                    result,
                    Err(ArchiveVerifyError::Failure(ArchiveVerifyFailure::Corrupt(
                        _
                    )))
                ) {
                    return Err(reject_password(verify, &password, method));
                }
                result
            }
            _ => match archive.by_index(index) {
                Ok(mut entry) => {
                    let size = entry.size();
                    verify.drain(&mut entry, Some(size))
                }
                Err(err) => Err(zip_failure(err).into()),
            },
        };
        verify.report(&name, outcome)?;
    }
    Ok(())
}

fn reject_password(
    verify: &Verifier<'_>,
    password: &super::ArchivePassword,
    method: ArchiveEncryptionMethod,
) -> ArchiveVerifyError {
    verify.password.as_ref().map_or_else(
        || ArchiveVerifyFailure::Encrypted.into(),
        |access| access.reject(password, method).into(),
    )
}

fn zip_failure(err: ZipError) -> ArchiveVerifyFailure {
    match err {
        ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) | ZipError::InvalidPassword => {
            ArchiveVerifyFailure::Encrypted
        }
        ZipError::UnsupportedArchive(_) => ArchiveVerifyFailure::Unsupported(err.to_string()),
        ZipError::Io(err) => stream_failure(err),
        _ => ArchiveVerifyFailure::Corrupt(err.to_string()),
    }
}

fn verify_tar_source(
    provider: &dyn VfsProvider,
    path: &VPath,
    kind: ArchiveKind,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    let reader = open_source(provider, path, verify.poll)?;
    let decoder = super::tar_stream::decode(reader, kind).map_err(stream_failure)?;
    verify_tar(decoder, verify)
}

fn verify_tar(reader: impl Read, verify: &mut Verifier<'_>) -> Result<(), ArchiveVerifyError> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(stream_failure)? {
        verify.check()?;
        let mut entry = entry.map_err(stream_failure)?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let size = entry.size();
        let outcome = verify.drain(&mut entry, Some(size));
        if !verify.report(&name, outcome)? {
            // Without seeking, a failed member prevents reliably locating the next header.
            return Ok(());
        }
    }
    // The tar end marker can arrive before gzip has checked its trailer CRC.
    verify.drain(&mut archive.into_inner(), None)
}

fn verify_sevenz_source(
    provider: &dyn VfsProvider,
    path: &VPath,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    // A seekable OS file keeps the compressed archive on disk; only providers
    // without one (SFTP, nested archives) buffer it.
    if let Ok(os_path) = provider.to_os_path(path) {
        let file =
            File::open(os_path).map_err(|err| ArchiveVerifyFailure::Unreadable(err.to_string()))?;
        let len = file
            .metadata()
            .map_err(|err| ArchiveVerifyFailure::Unreadable(err.to_string()))?
            .len();
        verify_sevenz(io::BufReader::new(file), len, verify)
    } else {
        let bytes = read_compressed(provider, path, verify.poll)?;
        let len = bytes.len() as u64;
        verify_sevenz(Cursor::new(bytes), len, verify)
    }
}

fn verify_sevenz(
    mut reader: impl Read + Seek,
    len: u64,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    verify.check()?;
    let method = ArchiveEncryptionMethod::SevenZAes;
    let mut archive = match SevenZArchive::read(&mut reader, len, &[]) {
        Err(sevenz_rust::Error::PasswordRequired)
            if verify
                .password
                .as_ref()
                .is_some_and(|access| !access.skip()) =>
        {
            let Some(access) = verify.password.as_ref() else {
                return Err(ArchiveVerifyFailure::Encrypted.into());
            };
            let password = access.get(ArchivePasswordScope::Headers, method)?;
            super::sevenz_aes::check_header_source(&mut reader)?;
            reader.seek(SeekFrom::Start(0)).map_err(stream_failure)?;
            SevenZArchive::read(&mut reader, len, &sevenz_secret(&password)).map_err(|error| {
                match sevenz_failure(error) {
                    ArchiveVerifyFailure::Encrypted
                    | ArchiveVerifyFailure::Corrupt(_)
                    | ArchiveVerifyFailure::Unreadable(_) => {
                        access.reject(&password, method).into()
                    }
                    other => ArchiveVerifyError::from(other),
                }
            })?
        }
        other => other.map_err(sevenz_failure)?,
    };
    separate_sevenz_empty_entries(&mut archive, verify)?;
    for (index, folder) in archive.folders.iter().enumerate() {
        verify.check()?;
        let start = archive.stream_map.folder_first_file_index[index];
        let count = folder.num_unpack_sub_streams;
        let entries = archive
            .files
            .get(start..start.saturating_add(count))
            .ok_or_else(|| ArchiveVerifyFailure::Corrupt("invalid 7z member range".to_owned()))?;
        let mut encrypted = false;
        for coder in &folder.coders {
            encrypted |=
                super::sevenz_aes::check_coder(coder.decompression_method_id(), &coder.properties)?;
        }
        let password = match verify.password.as_ref() {
            Some(access) if encrypted && !access.skip() => {
                Some(access.get(ArchivePasswordScope::Members, method)?)
            }
            _ => None,
        };
        let secret = password.as_ref().map(sevenz_secret);
        let decoder = BlockDecoder::new(
            index,
            &archive,
            secret.as_ref().map_or(&[], |secret| secret.as_slice()),
            &mut reader,
        );
        verify_sevenz_block(decoder, entries, encrypted, password.as_ref(), verify)?;
    }
    Ok(())
}

fn separate_sevenz_empty_entries(
    archive: &mut SevenZArchive,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    // BlockDecoder counts streams, but indexes directly into the file table.
    // Empty entries can appear between streams in the same solid block.
    let mut retained = 0;
    for (index, entry) in archive.files.iter().enumerate() {
        verify.check()?;
        if !entry.has_stream {
            verify.report(entry.name(), Ok(()))?;
            continue;
        }
        let folder = archive.stream_map.file_folder_index[index].ok_or_else(|| {
            ArchiveVerifyFailure::Corrupt("7z member has no stream block".to_owned())
        })?;
        let start = &mut archive.stream_map.folder_first_file_index[folder];
        if *start == index {
            *start = retained;
        }
        retained += 1;
    }
    archive.files.retain(|entry| entry.has_stream);
    Ok(())
}

fn verify_sevenz_block<R: Read + Seek>(
    decoder: BlockDecoder<'_, R>,
    entries: &[sevenz_rust::SevenZArchiveEntry],
    encrypted: bool,
    password: Option<&super::ArchivePassword>,
    verify: &mut Verifier<'_>,
) -> Result<(), ArchiveVerifyError> {
    let mut reported = 0;
    let mut rejected = false;
    let failure = if encrypted && password.is_none() {
        ArchiveVerifyFailure::Encrypted
    } else {
        let decoded = decoder.for_each_entries(&mut |entry, stream| {
            let outcome = verify.drain(stream, Some(entry.size()));
            if password.is_some() && matches!(outcome, Err(ArchiveVerifyError::Failure(_))) {
                rejected = true;
                return Ok(false);
            }
            let Ok(verified) = verify.report(entry.name(), outcome) else {
                return Ok(false);
            };
            reported += 1;
            Ok(verified)
        });
        verify.check()?;
        if let Some(password) = password {
            if rejected || decoded.is_err() {
                return Err(reject_password(
                    verify,
                    password,
                    ArchiveEncryptionMethod::SevenZAes,
                ));
            }
        }
        match decoded {
            Ok(true) => return Ok(()),
            Ok(false) => ArchiveVerifyFailure::Unreadable(
                "preceding 7z member in the same block failed".to_owned(),
            ),
            Err(err) => sevenz_failure(err),
        }
    };
    for entry in &entries[reported..] {
        verify.report(entry.name(), Err(failure.clone().into()))?;
    }
    Ok(())
}

fn sevenz_failure(err: sevenz_rust::Error) -> ArchiveVerifyFailure {
    use sevenz_rust::Error;
    match err {
        Error::PasswordRequired | Error::MaybeBadPassword(_) => ArchiveVerifyFailure::Encrypted,
        Error::UnsupportedVersion { .. }
        | Error::ExternalUnsupported
        | Error::UnsupportedCompressionMethod(_)
        | Error::MaxMemLimited { .. }
        | Error::Unsupported(_) => ArchiveVerifyFailure::Unsupported(err.to_string()),
        Error::Io(err, _) => stream_failure(err),
        _ => ArchiveVerifyFailure::Corrupt(err.to_string()),
    }
}
