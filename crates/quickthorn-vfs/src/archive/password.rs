//! Password requests and archive identity shared by providers and the session store.

use std::fmt;

use zeroize::Zeroizing;
use zip::HasZipMetadata;

use crate::VPath;

/// The archive identity used to look up a session password.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArchiveKey {
    /// Absolute virtual path, including any outer archive.
    pub path: VPath,
    /// Size in bytes.
    pub size: u64,
    /// Modification time in Unix epoch seconds, if known.
    pub mtime: Option<i64>,
}

/// Session password lookup for archive providers.
pub trait ArchivePasswordSource: Send + Sync {
    /// Obtain an owned password for this version of the archive.
    fn password_for(&self, key: &ArchiveKey) -> Option<ArchivePassword>;

    /// Look up a password for bulk work, allowing the session store to keep
    /// it alive until the job using that archive finishes.
    fn password_for_job(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        self.password_for(key)
    }

    /// Notify the source that this archive's password failed verification.
    fn rejected(&self, key: &ArchiveKey);

    /// Reject the password used by this read. Stores can preserve a newer
    /// password supplied while the read was in progress.
    fn reject_if_current(&self, key: &ArchiveKey, _password: &ArchivePassword) {
        self.rejected(key);
    }
}

/// An owned password whose buffer is zeroized on drop.
pub struct ArchivePassword(Zeroizing<String>);

impl ArchivePassword {
    /// Take ownership of the supplied password buffer.
    #[must_use]
    pub fn new(password: String) -> Self {
        Self(Zeroizing::new(password))
    }

    /// Borrow the password when passing it to an archive codec.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for ArchivePassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Debug for ArchivePassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// The part of an archive that requires a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchivePasswordScope {
    Headers,
    Members,
}

impl fmt::Display for ArchivePasswordScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Headers => "headers",
            Self::Members => "members",
        })
    }
}

/// The encryption method for a password request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveEncryptionMethod {
    ZipCrypto,
    ZipAes,
    SevenZAes,
}

impl fmt::Display for ArchiveEncryptionMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ZipCrypto => "ZipCrypto",
            Self::ZipAes => "WinZip AES",
            Self::SevenZAes => "7z AES",
        })
    }
}

/// Credentials for one bulk archive read. Skip mode deliberately avoids using
/// a password that another job may supply after this job chose to skip.
#[derive(Clone, Default)]
pub struct ArchiveAccess {
    pub source: Option<std::sync::Arc<dyn ArchivePasswordSource>>,
    pub skip_encrypted: bool,
}

impl ArchiveAccess {
    pub(super) fn for_archive<'a>(
        &'a self,
        provider: &dyn crate::VfsProvider,
        relative: &VPath,
        absolute: &VPath,
    ) -> BulkPassword<'a> {
        BulkPassword {
            access: self,
            path: absolute.clone(),
            key: provider.metadata(relative).ok().map(|metadata| ArchiveKey {
                path: absolute.clone(),
                size: metadata.size,
                mtime: metadata.mtime,
            }),
        }
    }
}

pub(super) struct BulkPassword<'a> {
    access: &'a ArchiveAccess,
    path: VPath,
    key: Option<ArchiveKey>,
}

impl BulkPassword<'_> {
    pub(super) fn get(
        &self,
        scope: ArchivePasswordScope,
        method: ArchiveEncryptionMethod,
    ) -> crate::Result<ArchivePassword> {
        if let Some(password) = self
            .key
            .as_ref()
            .filter(|_| !self.access.skip_encrypted)
            .and_then(|key| self.access.source.as_ref()?.password_for_job(key))
            .filter(|password| !password.expose_secret().is_empty())
        {
            return Ok(password);
        }
        Err(crate::VfsError::ArchivePasswordRequired {
            archive: self.path.clone(),
            scope,
            method,
        })
    }

    pub(super) fn reject(
        &self,
        password: &ArchivePassword,
        method: ArchiveEncryptionMethod,
    ) -> crate::VfsError {
        if let (Some(key), Some(source)) = (&self.key, &self.access.source) {
            source.reject_if_current(key, password);
        }
        crate::VfsError::ArchivePasswordRejected {
            archive: self.path.clone(),
            method,
        }
    }

    pub(super) fn skip(&self) -> bool {
        self.access.skip_encrypted
    }
}

pub(super) fn zip_method<R: std::io::Read>(
    file: &zip::read::ZipFile<'_, R>,
) -> ArchiveEncryptionMethod {
    if file.get_metadata().aes_mode.is_some() {
        ArchiveEncryptionMethod::ZipAes
    } else {
        ArchiveEncryptionMethod::ZipCrypto
    }
}

pub(super) fn sevenz_secret(password: &ArchivePassword) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(sevenz_rust::Password::from(password.expose_secret()).to_vec())
}
