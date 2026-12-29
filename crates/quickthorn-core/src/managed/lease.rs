use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, SecondsFormat, Utc};
use quickthorn_platform::{
    fs_no_follow::{self, OpenError},
    previous_name,
};
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::value::{to_raw_value, RawValue};

pub const FILE_NAME: &str = ".quickthorn-lease.json";
pub const MAX_BYTES: usize = 16 * 1024;
const SCHEMA: &str = "quickthorn.lease/v1";
const OLD_SCHEMA: &str = "helm.lease/v1"; // previous name

/// The file name of `folder`'s lease. A lease written under the product's
/// old name is renamed first; where that is refused, it is used as it is.
pub fn file_name(folder: &Path) -> &'static str {
    if previous_name::move_folder_note(folder, FILE_NAME) {
        FILE_NAME
    } else {
        previous_name::FOLDER_NOTE
    }
}

pub fn path_in(folder: &Path) -> PathBuf {
    folder.join(file_name(folder))
}

#[derive(Debug, thiserror::Error)]
pub enum LeaseError {
    #[error("lease exceeds 16 KiB")]
    TooLarge,
    #[error("unsupported-version: {0}")]
    Version(String),
    #[error("invalid lease JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid lease field {0:?}: {1}")]
    Field(&'static str, &'static str),
    #[error(transparent)]
    Open(#[from] OpenError),
    #[error(transparent)]
    Read(#[from] io::Error),
    #[error(transparent)]
    Provider(#[from] quickthorn_vfs::VfsError),
}

impl LeaseError {
    pub fn can_replace(&self) -> bool {
        !matches!(
            self,
            Self::Open(OpenError::Link | OpenError::Directory | OpenError::SpecialFile)
                | Self::Provider(
                    quickthorn_vfs::VfsError::LinkRefused { .. }
                        | quickthorn_vfs::VfsError::IsADirectory { .. }
                        | quickthorn_vfs::VfsError::NotRegularFile { .. }
                )
        )
    }

    pub fn repair(&self) -> &'static str {
        if !self.can_replace() {
            "move the link or non-file note aside before running managed adopt"
        } else if matches!(self, Self::Version(_)) {
            "update Quickthorn or run quickthorn-cli managed adopt <path> --kind <type> --replace"
        } else {
            "check file access or run quickthorn-cli managed adopt <path> --kind <type> --replace"
        }
    }
}

#[derive(Debug)]
pub struct Lease {
    fields: RawFields,
    pub kind: String,
    pub producer: String,
    pub created: DateTime<Utc>,
    pub retain_until: Option<DateTime<Utc>>,
    pub reason: Option<String>,
    pub path: Option<String>,
    pub pid: Option<u32>,
    pub pid_started: Option<DateTime<Utc>>,
    pub session: Option<String>,
    pub ended: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub supervision_lost: Option<String>,
    pub pin: bool,
}

impl Lease {
    pub fn parse(bytes: &[u8]) -> Result<Self, LeaseError> {
        if bytes.len() > MAX_BYTES {
            return Err(LeaseError::TooLarge);
        }
        // Check nested objects separately so extension values can retain
        // their original JSON, including integer and decimal precision.
        check_unique(serde_json::from_slice(bytes)?, 0)?;
        Self::from_fields(serde_json::from_slice(bytes)?)
    }

    fn from_fields(fields: RawFields) -> Result<Self, LeaseError> {
        let schema = required_string(&fields, "schema")?;
        if schema != SCHEMA && schema != OLD_SCHEMA {
            return Err(LeaseError::Version(schema));
        }
        let parse_date = |name| -> Result<Option<DateTime<Utc>>, LeaseError> {
            field::<String>(&fields, name, "expected an RFC 3339 timestamp")?
                .map(|s| {
                    DateTime::parse_from_rfc3339(&s)
                        .map(|date| date.with_timezone(&Utc))
                        .map_err(|_| LeaseError::Field(name, "expected an RFC 3339 timestamp"))
                })
                .transpose()
        };
        let ended = if fields
            .get("ended")
            .is_some_and(|value| value.get() != "null")
        {
            parse_date("ended")?
        } else {
            None
        };
        Ok(Self {
            kind: required_string(&fields, "kind")?,
            producer: required_string(&fields, "producer")?,
            created: parse_date("created")?.ok_or(LeaseError::Field("created", "required"))?,
            retain_until: parse_date("retainUntil")?,
            reason: field(&fields, "reason", "expected a string")?,
            path: field(&fields, "path", "expected a string")?,
            pid: field(&fields, "pid", "expected a process ID")?,
            pid_started: parse_date("pidStarted")?,
            session: field(&fields, "session", "expected a string")?,
            ended,
            exit_code: field(&fields, "exitCode", "expected an integer exit code")?,
            supervision_lost: field(&fields, "supervisionLost", "expected a string")?,
            pin: field(&fields, "pin", "expected a boolean")?.unwrap_or_default(),
            fields,
        })
    }

    pub fn for_folder(
        previous: Option<Self>,
        kind: String,
        reason: Option<String>,
        path: String,
        now: DateTime<Utc>,
    ) -> Result<Self, LeaseError> {
        let mut fields = previous.map_or_else(BTreeMap::new, |lease| lease.fields);
        fields.insert("schema".into(), to_raw_value(SCHEMA)?);
        fields.insert("kind".into(), to_raw_value(&kind)?);
        fields
            .entry("created".into())
            .or_insert(to_raw_value(&now.to_rfc3339())?);
        fields
            .entry("producer".into())
            .or_insert(to_raw_value("quickthorn-cli")?);
        fields.insert("path".into(), to_raw_value(&path)?);
        if let Some(reason) = reason {
            fields.insert("reason".into(), to_raw_value(&reason)?);
        }
        Self::from_fields(fields)
    }

    pub fn encode(&self) -> Result<Vec<u8>, LeaseError> {
        let bytes = serde_json::to_vec(&self.fields)?;
        if bytes.len() > MAX_BYTES {
            return Err(LeaseError::TooLarge);
        }
        Ok(bytes)
    }

    pub(super) fn for_session(
        path: String,
        kind: String,
        reason: Option<String>,
        session: String,
        producer: &str,
        at: DateTime<Utc>,
        identity: Option<(u32, SystemTime)>,
    ) -> Result<Self, LeaseError> {
        let mut fields = Self::for_folder(None, kind, reason, path, at)?.fields;
        fields.insert("session".into(), to_raw_value(&session)?);
        fields.insert("producer".into(), to_raw_value(producer)?);
        if let Some((pid, start)) = identity {
            let start = DateTime::<Utc>::from(start).to_rfc3339_opts(SecondsFormat::AutoSi, true);
            fields.insert("pid".into(), to_raw_value(&pid)?);
            fields.insert("pidStarted".into(), to_raw_value(&start)?);
        }
        Self::from_fields(fields)
    }

    /// This lease with `pin` set and `producer` recorded.
    pub(super) fn pinned(mut self, pin: bool, producer: &str) -> Result<Self, LeaseError> {
        self.fields.insert("pin".into(), to_raw_value(&pin)?);
        self.fields
            .insert("producer".into(), to_raw_value(producer)?);
        Self::from_fields(self.fields)
    }

    pub(super) fn end(&mut self, time: DateTime<Utc>) -> Result<(), LeaseError> {
        if self.ended.is_none() {
            let value = time.to_rfc3339_opts(SecondsFormat::AutoSi, true);
            self.fields.insert("ended".into(), to_raw_value(&value)?);
            self.ended = Some(time);
        }
        Ok(())
    }

    pub(super) fn end_with_exit_code(
        &mut self,
        time: DateTime<Utc>,
        exit_code: i32,
    ) -> Result<(), LeaseError> {
        self.end(time)?;
        self.fields
            .insert("exitCode".into(), to_raw_value(&exit_code)?);
        self.exit_code = Some(exit_code);
        Ok(())
    }

    pub(super) fn record_supervision_lost(
        &mut self,
        reason: String,
        exit_code: Option<i32>,
    ) -> Result<(), LeaseError> {
        self.fields
            .insert("supervisionLost".into(), to_raw_value(&reason)?);
        self.supervision_lost = Some(reason);
        if let Some(code) = exit_code {
            self.fields.insert("exitCode".into(), to_raw_value(&code)?);
            self.exit_code = Some(code);
        }
        Ok(())
    }
}

pub fn read_disk(path: &Path) -> Result<Option<Lease>, LeaseError> {
    let file = match fs_no_follow::open_regular_file(path) {
        Ok(file) => file,
        Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Lease::parse(&bytes).map(Some)
}

type RawFields = BTreeMap<String, Box<RawValue>>;

fn required_string(fields: &RawFields, key: &'static str) -> Result<String, LeaseError> {
    field::<String>(fields, key, "expected a string")?
        .filter(|value| !value.trim().is_empty())
        .ok_or(LeaseError::Field(key, "a nonempty string is required"))
}

fn field<T: serde::de::DeserializeOwned>(
    fields: &RawFields,
    key: &'static str,
    problem: &'static str,
) -> Result<Option<T>, LeaseError> {
    fields
        .get(key)
        .map(|value| serde_json::from_str(value.get()).map_err(|_| LeaseError::Field(key, problem)))
        .transpose()
}

/// Descend only into objects and arrays. Primitive values are already valid
/// JSON, and a raw number never needs to fit Rust's integer or float types.
fn check_unique(raw: &RawValue, depth: usize) -> Result<(), serde_json::Error> {
    if depth >= 128 {
        return Err(de::Error::custom("lease JSON is nested too deeply"));
    }
    let mut input = serde_json::Deserializer::from_str(raw.get());
    match raw.get().as_bytes().first() {
        Some(b'{') => input.deserialize_map(UniqueVisitor(depth)),
        Some(b'[') => input.deserialize_seq(UniqueVisitor(depth)),
        _ => Ok(()),
    }
}

struct UniqueVisitor(usize);

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON without duplicate keys")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<(), A::Error> {
        let mut seen = BTreeSet::new();
        while let Some(key) = source.next_key::<String>()? {
            if seen.contains(&key) {
                return Err(de::Error::custom(format!("duplicate key {key:?}")));
            }
            seen.insert(key);
            check_unique(source.next_value()?, self.0 + 1).map_err(de::Error::custom)?;
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut source: A) -> Result<(), A::Error> {
        while let Some(child) = source.next_element()? {
            check_unique(child, self.0 + 1).map_err(de::Error::custom)?;
        }
        Ok(())
    }
}
