//! Synchronous v1 load and save of `recent-folders.toml`.
//!
//! These functions take no lock and do not debounce; [`super::RecentWriter`]
//! holds `recent-folders.toml.lock` around them.

use std::path::Path;

use quickthorn_api::FavoriteTarget;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{MAX_FILE_BYTES, RECORD_CAP, SCHEMA_VERSION};
use crate::atomic_file;
use crate::suggestions::{encoded_path_len, SuggestionPath, MAX_ENCODED_PATH_BYTES};

/// One remembered folder. Higher `seq` is more recent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentRecord {
    pub path: SuggestionPath,
    pub seq: u64,
}

/// A loaded or to-be-written file. Records are ordered newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentSnapshot {
    pub instance: String,
    pub records: Vec<RecentRecord>,
}

/// Why a recent-folders file cannot be used as v1 data.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RecentCorrupt {
    #[error("recent-folders file is {bytes} bytes, over the limit")]
    Oversize { bytes: u64 },
    #[error("recent-folders file could not be read: {message}")]
    Unreadable { message: String },
    #[error("recent-folders file is not valid TOML: {message}")]
    Toml { message: String },
    #[error("recent-folders file has an unknown field: {message}")]
    UnknownField { message: String },
    #[error("recent-folders file version {found} is not supported")]
    InvalidVersion { found: u32 },
    #[error("recent-folders file has {count} records, over the limit")]
    TooManyRecords { count: usize },
    #[error("recent-folders file repeats a folder path")]
    DuplicatePath,
    #[error("recent-folders file repeats an order number")]
    DuplicateSeq,
    #[error("a folder path is not a local folder: {message}")]
    PathNotLocal { message: String },
    #[error("a folder path encodes to {bytes} bytes, over the limit")]
    PathTooLong { bytes: usize },
}

/// What [`read_recent`] found. A missing file does not create one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadRecent {
    Missing,
    Ready(RecentSnapshot),
    Newer { version: u32 },
    Corrupt(RecentCorrupt),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecentDocument {
    version: u32,
    instance: String,
    #[serde(default)]
    folder: Vec<RecentFolder>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecentFolder {
    seq: u64,
    path: SuggestionPath,
}

#[derive(Deserialize)]
struct VersionProbe {
    version: u32,
}

/// Load `path`. Records come back newest first.
pub fn read_recent(path: &Path) -> ReadRecent {
    let bytes = match read_bounded(path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return ReadRecent::Missing,
        Err(reason) => return ReadRecent::Corrupt(reason),
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return ReadRecent::Corrupt(RecentCorrupt::Toml {
            message: "recent-folders file is not UTF-8".into(),
        });
    };
    match classify(&text) {
        Ok(read) => read,
        Err(reason) => ReadRecent::Corrupt(reason),
    }
}

/// Publish `snapshot` through a temp sibling. Records are written newest first.
pub fn write_recent(path: &Path, snapshot: &RecentSnapshot) -> std::io::Result<()> {
    let mut records = snapshot.records.clone();
    records.sort_by_key(|record| std::cmp::Reverse(record.seq));
    let document = RecentDocument {
        version: SCHEMA_VERSION,
        instance: snapshot.instance.clone(),
        folder: records
            .into_iter()
            .map(|record| RecentFolder {
                seq: record.seq,
                path: record.path,
            })
            .collect(),
    };
    let encoded = toml::to_string_pretty(&document)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    atomic_file::write(path, encoded.as_bytes())
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, RecentCorrupt> {
    let unreadable = |error: std::io::Error| RecentCorrupt::Unreadable {
        message: error.to_string(),
    };
    match std::fs::metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(error)),
        Ok(metadata) if metadata.len() > MAX_FILE_BYTES => {
            return Err(RecentCorrupt::Oversize {
                bytes: metadata.len(),
            })
        }
        Ok(_) => {}
    }
    match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable(error)),
        Ok(bytes) if bytes.len() as u64 > MAX_FILE_BYTES => Err(RecentCorrupt::Oversize {
            bytes: bytes.len() as u64,
        }),
        Ok(bytes) => Ok(Some(bytes)),
    }
}

fn classify(text: &str) -> Result<ReadRecent, RecentCorrupt> {
    let version = match toml::from_str::<VersionProbe>(text) {
        Ok(probe) => probe.version,
        Err(error) => return Err(parse_reason(error)),
    };
    if version > SCHEMA_VERSION {
        return Ok(ReadRecent::Newer { version });
    }
    if version != SCHEMA_VERSION {
        return Err(RecentCorrupt::InvalidVersion { found: version });
    }
    let document = toml::from_str::<RecentDocument>(text).map_err(parse_reason)?;
    if document.folder.len() > RECORD_CAP {
        return Err(RecentCorrupt::TooManyRecords {
            count: document.folder.len(),
        });
    }
    let mut records: Vec<RecentRecord> = Vec::with_capacity(document.folder.len());
    for folder in document.folder {
        validate_path(&folder.path)?;
        if records.iter().any(|record| record.path == folder.path) {
            return Err(RecentCorrupt::DuplicatePath);
        }
        if records.iter().any(|record| record.seq == folder.seq) {
            return Err(RecentCorrupt::DuplicateSeq);
        }
        records.push(RecentRecord {
            path: folder.path,
            seq: folder.seq,
        });
    }
    records.sort_by_key(|record| std::cmp::Reverse(record.seq));
    Ok(ReadRecent::Ready(RecentSnapshot {
        instance: document.instance,
        records,
    }))
}

fn validate_path(path: &SuggestionPath) -> Result<(), RecentCorrupt> {
    let encoded = encoded_path_len(path).ok_or_else(|| RecentCorrupt::PathNotLocal {
        message: "path could not be encoded".into(),
    })?;
    if encoded > MAX_ENCODED_PATH_BYTES {
        return Err(RecentCorrupt::PathTooLong { bytes: encoded });
    }
    let SuggestionPath::Local { segments } = path;
    crate::favorite_local_path(&FavoriteTarget::Local {
        segments: segments.clone(),
    })
    .map(|_| ())
    .map_err(|error| RecentCorrupt::PathNotLocal {
        message: error.to_string(),
    })
}

fn parse_reason(error: toml::de::Error) -> RecentCorrupt {
    let message = error.to_string();
    if message.to_ascii_lowercase().contains("unknown field") {
        RecentCorrupt::UnknownField { message }
    } else {
        RecentCorrupt::Toml { message }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recent_folders::{MAX_FILE_BYTES, RECORD_CAP};
    use quickthorn_api::FavoritePathSegment;

    fn folder(names: &[&str]) -> SuggestionPath {
        SuggestionPath::Local {
            segments: names
                .iter()
                .map(|name| FavoritePathSegment::Text {
                    value: (*name).to_owned(),
                })
                .collect(),
        }
    }

    fn snapshot(paths: &[(&[&str], u64)]) -> RecentSnapshot {
        RecentSnapshot {
            instance: "c0123456789abcdef".into(),
            records: paths
                .iter()
                .map(|(names, seq)| RecentRecord {
                    path: folder(names),
                    seq: *seq,
                })
                .collect(),
        }
    }

    fn header() -> &'static str {
        "version = 1\ninstance = \"c0123456789abcdef\"\n"
    }

    fn record(names: &[&str], seq: u64) -> String {
        let segments: Vec<String> = names
            .iter()
            .map(|name| format!("{{ kind = \"text\", value = \"{name}\" }}"))
            .collect();
        format!(
            "\n[[folder]]\nseq = {seq}\n[folder.path]\nkind = \"local\"\nsegments = [{}]\n",
            segments.join(", ")
        )
    }

    #[test]
    fn missing_file_is_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            read_recent(&dir.path().join("recent-folders.toml")),
            ReadRecent::Missing
        );
    }

    #[test]
    fn round_trip_keeps_paths_and_orders_newest_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        // Written out of order on purpose: the reader must sort by seq.
        let written = snapshot(&[
            (&["home", "me", "a"], 3),
            (&["home", "me", "c"], 9),
            (&["home", "me", "b"], 5),
        ]);
        write_recent(&path, &written).expect("write");
        let ReadRecent::Ready(read) = read_recent(&path) else {
            panic!("ready store expected");
        };
        assert_eq!(read.instance, written.instance);
        let mut expected = written.records.clone();
        expected.sort_by_key(|record| std::cmp::Reverse(record.seq));
        assert_eq!(read.records, expected);
    }

    #[test]
    fn written_file_holds_only_path_and_order() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        write_recent(&path, &snapshot(&[(&["home", "me", "a"], 1)])).expect("write");
        let text = std::fs::read_to_string(&path).expect("read");
        let value: toml::Value = toml::from_str(&text).expect("toml");
        let table = value.as_table().expect("table");
        let mut top: Vec<_> = table.keys().cloned().collect();
        top.sort();
        assert_eq!(top, ["folder", "instance", "version"]);
        let folder = table["folder"].as_array().expect("array")[0]
            .as_table()
            .expect("record");
        let mut fields: Vec<_> = folder.keys().cloned().collect();
        fields.sort();
        assert_eq!(fields, ["path", "seq"]);
    }

    #[test]
    fn newer_version_is_reported_not_parsed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        std::fs::write(&path, "version = 2\nsomething_new = true\n").expect("fixture");
        assert_eq!(read_recent(&path), ReadRecent::Newer { version: 2 });
    }

    #[test]
    fn invalid_documents_are_corrupt_with_their_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        type Expect = fn(&RecentCorrupt) -> bool;
        let cases: Vec<(String, Expect)> = vec![
            ("not toml [".into(), |r| {
                matches!(r, RecentCorrupt::Toml { .. })
            }),
            (format!("{}extra = 1\n", header()), |r| {
                matches!(r, RecentCorrupt::UnknownField { .. })
            }),
            ("version = 0\ninstance = \"x\"\n".into(), |r| {
                matches!(r, RecentCorrupt::InvalidVersion { found: 0 })
            }),
            (
                format!("{}{}{}", header(), record(&["a"], 1), record(&["a"], 2)),
                |r| matches!(r, RecentCorrupt::DuplicatePath),
            ),
            (
                format!("{}{}{}", header(), record(&["a"], 4), record(&["b"], 4)),
                |r| matches!(r, RecentCorrupt::DuplicateSeq),
            ),
            (format!("{}{}", header(), record(&[".."], 1)), |r| {
                matches!(r, RecentCorrupt::PathNotLocal { .. })
            }),
        ];
        for (text, expected) in cases {
            std::fs::write(&path, &text).expect("fixture");
            match read_recent(&path) {
                ReadRecent::Corrupt(reason) => assert!(expected(&reason), "{text}: {reason:?}"),
                other => panic!("{text}: expected corrupt, got {other:?}"),
            }
        }
    }

    #[test]
    fn too_many_records_is_corrupt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        let mut text = header().to_owned();
        for index in 0..=RECORD_CAP {
            let name = format!("f{index}");
            text.push_str(&record(&[name.as_str()], index as u64));
        }
        std::fs::write(&path, text).expect("fixture");
        assert_eq!(
            read_recent(&path),
            ReadRecent::Corrupt(RecentCorrupt::TooManyRecords {
                count: RECORD_CAP + 1
            })
        );
    }

    #[test]
    fn oversize_file_is_corrupt_before_parsing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        let bytes = vec![b'#'; usize::try_from(MAX_FILE_BYTES).expect("fits") + 1];
        std::fs::write(&path, bytes).expect("fixture");
        assert!(matches!(
            read_recent(&path),
            ReadRecent::Corrupt(RecentCorrupt::Oversize { .. })
        ));
    }

    #[test]
    fn overlong_path_is_corrupt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("recent-folders.toml");
        let long = "x".repeat(crate::suggestions::MAX_ENCODED_PATH_BYTES);
        std::fs::write(
            &path,
            format!("{}{}", header(), record(&[long.as_str()], 1)),
        )
        .expect("fixture");
        assert!(matches!(
            read_recent(&path),
            ReadRecent::Corrupt(RecentCorrupt::PathTooLong { .. })
        ));
    }
}
