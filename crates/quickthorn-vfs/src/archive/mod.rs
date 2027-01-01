//! Archive sniffing and archive-backed [`VfsProvider`]s.

mod byte_source;
mod inspect;
mod iso;
mod pack;
mod password;
#[cfg(feature = "unrar")]
mod rar;
mod sevenz;
mod sevenz_aes;
mod sevenz_pack;
mod sniff;
mod tar;
mod tar_headers;
mod tar_index;
mod tar_pack;
mod tar_stream;
mod verify;
mod walk;
mod zip;
mod zip_pack;
mod zip_password;

pub use inspect::{
    inspect_archive_bytes, inspect_archive_from_provider, inspect_archive_with_access,
    ArchiveInspectLimits, ArchiveInspectOutcome, ArchiveMemberInfo, ArchiveVisitor, MemberAction,
};
pub use pack::{
    member_names_for_sources, pack_and_publish, pack_and_publish_with_options,
    pack_and_publish_with_proof, pack_kind_from_name, validate_pack_encryption,
    validate_pack_without_compression, PackEncryption, PackInput, PackOptions, PackPublication,
};
pub use password::{
    ArchiveAccess, ArchiveEncryptionMethod, ArchiveKey, ArchivePassword, ArchivePasswordScope,
    ArchivePasswordSource,
};
#[cfg(feature = "unrar")]
pub use rar::RarArchiveProvider;
pub use sevenz::SevenZArchiveProvider;
pub use sniff::{is_archive_extension, sniff_archive, sniff_archive_bytes, ArchiveKind};
pub use tar::TarArchiveProvider;
pub use tar_index::ArchiveIndexStatus;
pub use verify::{
    verify_archive, verify_archive_with_access, ArchiveVerifyError, ArchiveVerifyFailure,
};
pub use walk::{ArchiveWalk, WalkMember};
pub use zip::{DirectZipMember, LocalZipUnpackIndex, LocalZipUnpackWorker, ZipArchiveProvider};

use std::sync::Arc;

use crate::{Result, VPath, VfsProvider};

/// Build the browsing provider for a sniffed archive on its parent provider.
pub fn open_archive_provider(
    parent: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    kind: ArchiveKind,
) -> Result<Arc<dyn VfsProvider + Send + Sync>> {
    match kind {
        ArchiveKind::Zip => Ok(Arc::new(ZipArchiveProvider::new(parent, path))),
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::TarXz
        | ArchiveKind::TarZstd
        | ArchiveKind::TarBzip2 => Ok(Arc::new(TarArchiveProvider::new(parent, path, kind))),
        ArchiveKind::Iso => Ok(Arc::new(iso::IsoArchiveProvider::open(
            parent.as_ref(),
            &path,
        )?)),
        ArchiveKind::SevenZ => Ok(Arc::new(SevenZArchiveProvider::new(parent, path))),
        #[cfg(feature = "unrar")]
        ArchiveKind::Rar => Ok(Arc::new(RarArchiveProvider::new(parent, path))),
        #[cfg(not(feature = "unrar"))]
        ArchiveKind::Rar => Err(crate::VfsError::Unsupported { op: "enter" }),
    }
}

/// Build a browsing provider with a password source for encrypted archives.
pub fn open_archive_provider_with_password_source(
    parent: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    kind: ArchiveKind,
    archive: VPath,
    source: Arc<dyn ArchivePasswordSource>,
) -> Result<Arc<dyn VfsProvider + Send + Sync>> {
    match kind {
        ArchiveKind::Zip => Ok(Arc::new(
            ZipArchiveProvider::new(parent, path).with_password_source(archive, source),
        )),
        ArchiveKind::SevenZ => Ok(Arc::new(
            SevenZArchiveProvider::new(parent, path).with_password_source(archive, source),
        )),
        _ => open_archive_provider(parent, path, kind),
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian civil date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
