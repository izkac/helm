//! Version 1 of the named-preset file next to settings.toml.
//! Cooperating writers lock the read-modify-write cycle and publish atomically.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use quickthorn_api::{MultiRenameCase, MultiRenamePreset, MultiRenameRulesSnapshot};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::store_lock::{acquire_store_lock, StoreLockError};

const VERSION: u32 = 1;
const FILE_NAME: &str = "multi_rename_presets.toml";

/// Persistent user presets. A missing file is an empty store.
#[derive(Debug, Clone)]
pub struct MultiRenamePresetStore {
    path: PathBuf,
}

impl MultiRenamePresetStore {
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn in_config_dir(dir: &Path) -> Self {
        Self::at(dir.join(FILE_NAME))
    }

    pub(crate) fn beside_settings(path: &Path) -> Self {
        Self::at(path.with_file_name(FILE_NAME))
    }

    pub fn list(&self) -> Result<Vec<MultiRenamePreset>> {
        Ok(self.read()?.presets.into_iter().map(Into::into).collect())
    }

    pub fn load(&self, name: &str) -> Result<MultiRenamePreset> {
        self.list()?
            .into_iter()
            .find(|preset| preset.name == name)
            .ok_or_else(|| CoreError::MultiRenamePresetMissing(name.to_owned()))
    }

    /// Create a preset or replace the rules saved under its exact name.
    pub fn save(&self, preset: MultiRenamePreset) -> Result<()> {
        self.validate(&preset.name, &preset.rules)?;
        self.update(|doc| {
            if let Some(existing) = doc.presets.iter_mut().find(|item| item.name == preset.name) {
                existing.rules = preset.rules;
            } else {
                doc.presets.push(StoredPreset {
                    name: preset.name,
                    rules: preset.rules,
                });
            }
            Ok(())
        })
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        self.update(|doc| {
            let index = doc
                .presets
                .iter()
                .position(|preset| preset.name == name)
                .ok_or_else(|| CoreError::MultiRenamePresetMissing(name.to_owned()))?;
            doc.presets.remove(index);
            Ok(())
        })
    }

    fn read(&self) -> Result<Document> {
        let body = match std::fs::read_to_string(&self.path) {
            Ok(body) => body,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Document {
                    version: VERSION,
                    presets: Vec::new(),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                return Err(self.invalid(error));
            }
            Err(error) => return Err(self.io(error)),
        };
        let doc: Document = toml::from_str(&body).map_err(|error| self.invalid(error))?;
        if doc.version != VERSION {
            return Err(self.invalid(format!(
                "unsupported preset version {} (expected {VERSION})",
                doc.version
            )));
        }
        let mut names = HashSet::new();
        for item in &doc.presets {
            self.validate(&item.name, &item.rules)?;
            if !names.insert(&item.name) {
                return Err(self.invalid(format!("duplicate preset name {:?}", item.name)));
            }
        }
        Ok(doc)
    }

    fn update(&self, update: impl FnOnce(&mut Document) -> Result<()>) -> Result<()> {
        if let Some(parent) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| self.io(error))?;
        }
        let lock_path = self.path.with_extension("toml.lock");
        let _lock = acquire_store_lock(
            &lock_path,
            Duration::from_millis(500),
            Instant::now,
            std::thread::sleep,
        )
        .map_err(|error| match error {
            StoreLockError::Busy => self.io("another Quickthorn process is updating presets"),
            StoreLockError::Io { path, message } => CoreError::MultiRenamePresetIo {
                path,
                reason: message,
            },
        })?;
        let mut doc = self.read()?;
        update(&mut doc)?;
        let body = toml::to_string_pretty(&doc).map_err(|error| self.invalid(error))?;
        crate::atomic_file::write(&self.path, body.as_bytes()).map_err(|error| self.io(error))
    }

    fn validate(&self, name: &str, rules: &MultiRenameRulesSnapshot) -> Result<()> {
        if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
            return Err(self.invalid(
                "preset names must be nonempty plain text without surrounding whitespace",
            ));
        }
        crate::multi_rename::RenameProgram::compile(rules)
            .map(|_| ())
            .map_err(|reason| self.invalid(format!("preset {name:?}: {reason}")))
    }

    fn invalid(&self, reason: impl ToString) -> CoreError {
        CoreError::MultiRenamePresetInvalid {
            path: self.path.display().to_string(),
            reason: reason.to_string(),
        }
    }

    fn io(&self, reason: impl ToString) -> CoreError {
        CoreError::MultiRenamePresetIo {
            path: self.path.display().to_string(),
            reason: reason.to_string(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    #[serde(default)]
    presets: Vec<StoredPreset>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPreset {
    name: String,
    #[serde(with = "StoredRules")]
    rules: MultiRenameRulesSnapshot,
}

impl From<StoredPreset> for MultiRenamePreset {
    fn from(preset: StoredPreset) -> Self {
        Self {
            name: preset.name,
            rules: preset.rules,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "MultiRenameRulesSnapshot", deny_unknown_fields)]
struct StoredRules {
    mask: String,
    search: String,
    replace: String,
    regex: bool,
    #[serde(with = "toml_unsigned")]
    counter_start: u64,
    #[serde(with = "toml_unsigned")]
    counter_step: u64,
    counter_width: usize,
    case: MultiRenameCase,
}

// TOML integers are signed. Keep ordinary values numeric and store the upper
// half of the rename counter's u64 range as quoted decimal.
mod toml_unsigned {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        match i64::try_from(*value) {
            Ok(signed) => serializer.serialize_i64(signed),
            Err(_) => serializer.serialize_str(&value.to_string()),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Unsigned {
            Number(u64),
            Decimal(String),
        }
        match Unsigned::deserialize(deserializer)? {
            Unsigned::Number(value) => Ok(value),
            Unsigned::Decimal(value) => value.parse().map_err(serde::de::Error::custom),
        }
    }
}
