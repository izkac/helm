//! Portable credential store for remote passwords.
//!
//! Production uses the OS keychain via [`keyring`]. Tests inject
//! [`FakeCredentialStore`] so CI does not need Secret Service / Keychain.
//!
//! Quickthorn MUST NOT write secrets into Quickthorn-owned config files — only through
//! this port (or transient CLI/env for fixtures).

use std::collections::HashMap;
use std::sync::Mutex;

use thiserror::Error;

use crate::previous_name;

/// Service name for SFTP passwords in the OS keychain.
pub const SFTP_SERVICE: &str = "quickthorn.sftp";

/// Build the keychain account id for an SFTP endpoint.
#[must_use]
pub fn sftp_account(username: &str, host: &str, port: u16) -> String {
    format!("{username}@{host}:{port}")
}

/// Build the keychain account id for an SFTP key file's passphrase. The
/// passphrase belongs to the key, not to a host, so servers sharing one key
/// share one entry.
#[must_use]
pub fn sftp_key_account(key_file: &std::path::Path) -> String {
    format!("key:{}", key_file.display())
}

/// Failures from credential store operations.
///
/// Secret values MUST NOT appear in [`Display`] or [`Debug`] output.
#[derive(Error, Clone, PartialEq, Eq)]
pub enum CredentialError {
    /// No credential exists for the requested service/account.
    #[error("credential not found for service `{service}` account `{account}`")]
    NotFound {
        /// Keychain service name.
        service: String,
        /// Keychain account / user key.
        account: String,
    },

    /// The OS / backend refused or failed the operation.
    #[error("credential backend error for service `{service}` account `{account}`: {reason}")]
    Backend {
        /// Keychain service name.
        service: String,
        /// Keychain account / user key.
        account: String,
        /// Human-readable reason (must not include the secret).
        reason: String,
    },
}

impl std::fmt::Debug for CredentialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { service, account } => f
                .debug_struct("NotFound")
                .field("service", service)
                .field("account", account)
                .finish(),
            Self::Backend {
                service,
                account,
                reason,
            } => f
                .debug_struct("Backend")
                .field("service", service)
                .field("account", account)
                .field("reason", reason)
                .finish(),
        }
    }
}

/// Result alias for credential operations.
pub type Result<T> = std::result::Result<T, CredentialError>;

/// Injectable seam for storing and retrieving secrets.
///
/// Production: [`OsKeychain`]. Tests: [`FakeCredentialStore`].
pub trait CredentialStore: Send + Sync {
    /// Retrieve a secret previously stored for `service` / `account`.
    ///
    /// # Errors
    /// [`CredentialError::NotFound`] when absent; [`CredentialError::Backend`]
    /// on OS/backend failure.
    fn get(&self, service: &str, account: &str) -> Result<String>;

    /// Store `secret` for `service` / `account`, replacing any prior value.
    ///
    /// # Errors
    /// [`CredentialError::Backend`] on OS/backend failure.
    fn set(&self, service: &str, account: &str, secret: &str) -> Result<()>;

    /// Delete the credential for `service` / `account`.
    ///
    /// Missing entries MAY succeed (idempotent) or return [`CredentialError::NotFound`].
    ///
    /// # Errors
    /// [`CredentialError::NotFound`] or [`CredentialError::Backend`].
    fn delete(&self, service: &str, account: &str) -> Result<()>;

    /// Report whether a secret exists for `service` / `account` without returning it.
    ///
    /// Present → [`Ok`]`(true)`; absent → [`Ok`]`(false)` (not [`CredentialError::NotFound`]).
    ///
    /// # Errors
    /// [`CredentialError::Backend`] on OS/backend failure.
    fn has(&self, service: &str, account: &str) -> Result<bool>;
}

/// Production backend — OS keychain via [`keyring`]. A password saved under the
/// product's old name moves to the new one when it is first asked for.
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeychain;

impl CredentialStore for OsKeychain {
    fn get(&self, service: &str, account: &str) -> Result<String> {
        match Keychain.get(service, account) {
            Err(CredentialError::NotFound { .. }) => {
                previous_name::move_secret(&Keychain, service, account)
            }
            other => other,
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        Keychain.set(service, account, secret)
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let old = previous_name::old_service(service).map(|old| Keychain.delete(&old, account));
        match (Keychain.delete(service, account), old) {
            (Err(CredentialError::NotFound { .. }), Some(Ok(()))) => Ok(()),
            (result, _) => result,
        }
    }

    fn has(&self, service: &str, account: &str) -> Result<bool> {
        match self.get(service, account) {
            Ok(_secret) => Ok(true),
            Err(CredentialError::NotFound { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

struct Keychain;

impl CredentialStore for Keychain {
    fn get(&self, service: &str, account: &str) -> Result<String> {
        let entry =
            keyring::Entry::new(service, account).map_err(|err| CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            })?;
        match entry.get_password() {
            Ok(secret) => Ok(secret),
            Err(keyring::Error::NoEntry) => Err(CredentialError::NotFound {
                service: service.to_owned(),
                account: account.to_owned(),
            }),
            Err(err) => Err(CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            }),
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        let entry =
            keyring::Entry::new(service, account).map_err(|err| CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            })?;
        entry
            .set_password(secret)
            .map_err(|err| CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            })
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let entry =
            keyring::Entry::new(service, account).map_err(|err| CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            })?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Err(CredentialError::NotFound {
                service: service.to_owned(),
                account: account.to_owned(),
            }),
            Err(err) => Err(CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            }),
        }
    }

    fn has(&self, service: &str, account: &str) -> Result<bool> {
        let entry =
            keyring::Entry::new(service, account).map_err(|err| CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            })?;
        // keyring has no existence-only API; map get without returning the secret.
        match entry.get_password() {
            Ok(_secret) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(err) => Err(CredentialError::Backend {
                service: service.to_owned(),
                account: account.to_owned(),
                reason: err.to_string(),
            }),
        }
    }
}

/// In-memory credential store for tests (no OS keychain).
#[derive(Debug, Default)]
pub struct FakeCredentialStore {
    inner: Mutex<HashMap<(String, String), String>>,
}

impl FakeCredentialStore {
    /// Empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for FakeCredentialStore {
    fn get(&self, service: &str, account: &str) -> Result<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&(service.to_owned(), account.to_owned()))
            .cloned()
            .ok_or_else(|| CredentialError::NotFound {
                service: service.to_owned(),
                account: account.to_owned(),
            })
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert((service.to_owned(), account.to_owned()), secret.to_owned());
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard
            .remove(&(service.to_owned(), account.to_owned()))
            .is_some()
        {
            Ok(())
        } else {
            Err(CredentialError::NotFound {
                service: service.to_owned(),
                account: account.to_owned(),
            })
        }
    }

    fn has(&self, service: &str, account: &str) -> Result<bool> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.contains_key(&(service.to_owned(), account.to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sftp_account_formats_user_host_port() {
        assert_eq!(sftp_account("alice", "nas.local", 22), "alice@nas.local:22");
    }

    #[test]
    fn fake_set_get_delete_round_trip() {
        let store = FakeCredentialStore::new();
        let account = sftp_account("u", "h", 2222);
        store.set(SFTP_SERVICE, &account, "s3cret").expect("set");
        assert_eq!(store.get(SFTP_SERVICE, &account).expect("get"), "s3cret");
        store.delete(SFTP_SERVICE, &account).expect("delete");
        let err = store.get(SFTP_SERVICE, &account).expect_err("missing");
        assert!(matches!(err, CredentialError::NotFound { .. }));
    }

    #[test]
    fn fake_missing_is_not_found() {
        let store = FakeCredentialStore::new();
        let err = store
            .get(SFTP_SERVICE, "nobody@nowhere:22")
            .expect_err("must miss");
        match err {
            CredentialError::NotFound { service, account } => {
                assert_eq!(service, SFTP_SERVICE);
                assert_eq!(account, "nobody@nowhere:22");
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn fake_has_reports_present_without_returning_secret() {
        let store = FakeCredentialStore::new();
        let account = sftp_account("alice", "nas.local", 22);
        store
            .set(SFTP_SERVICE, &account, "s3cret-present")
            .expect("set");
        assert!(store.has(SFTP_SERVICE, &account).expect("has"));
        // `has` returns bool only — secret stays behind get.
        assert_eq!(
            store.get(SFTP_SERVICE, &account).expect("get"),
            "s3cret-present"
        );
    }

    #[test]
    fn fake_has_reports_absent_as_ok_false() {
        let store = FakeCredentialStore::new();
        let account = sftp_account("nobody", "nowhere", 22);
        assert!(!store.has(SFTP_SERVICE, &account).expect("has"));
        // Absent must not surface as NotFound from has.
        let get_err = store.get(SFTP_SERVICE, &account).expect_err("get miss");
        assert!(matches!(get_err, CredentialError::NotFound { .. }));
    }

    #[test]
    fn credential_error_debug_does_not_embed_secret() {
        let err = CredentialError::Backend {
            service: SFTP_SERVICE.to_owned(),
            account: "u@h:22".to_owned(),
            reason: "denied".to_owned(),
        };
        let rendered = format!("{err:?}");
        assert!(!rendered.contains("s3cret"));
        assert!(rendered.contains("Backend"));
    }
}
