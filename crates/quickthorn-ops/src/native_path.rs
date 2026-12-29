//! Lossless overlays for the two durable path serializers. Ordinary Unicode
//! paths retain their existing representation; display text is never authority.
use quickthorn_vfs::VfsName;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeSegment {
    index: usize,
    encoding: String,
    value: String,
}

pub(crate) fn encode(names: &[VfsName]) -> Vec<NativeSegment> {
    encode_iter(names.iter())
}

pub(crate) fn encode_iter<'a>(names: impl Iterator<Item = &'a VfsName>) -> Vec<NativeSegment> {
    names
        .enumerate()
        .filter_map(|(index, name)| {
            if name.as_os_str().to_str().is_some() {
                return None;
            }
            let (encoding, value) = quickthorn_platform::native_names::encode(name.as_os_str());
            Some(NativeSegment {
                index,
                encoding: encoding.into(),
                value,
            })
        })
        .collect()
}

pub(crate) fn decode(display: &[String], native: &[NativeSegment]) -> Result<Vec<VfsName>, String> {
    let mut names = display
        .iter()
        .map(|s| VfsName::from(s.as_str()))
        .collect::<Vec<_>>();
    let mut seen = std::collections::BTreeSet::new();
    for component in native {
        if component.index >= names.len() || !seen.insert(component.index) {
            return Err("Native path overlay has an invalid or duplicate component index".into());
        }
        let raw = quickthorn_platform::native_names::decode(&component.encoding, &component.value)?;
        let bytes = raw.as_encoded_bytes();
        if raw.to_str().is_some() || bytes.contains(&0) || bytes.contains(&b'/') {
            return Err("Native path overlay is not a valid raw path component".into());
        }
        let name = VfsName::from(raw);
        if name.display() != display[component.index] {
            return Err("Native path overlay disagrees with its display component".into());
        }
        names[component.index] = name;
    }
    Ok(names)
}

// JSON escapes quotes inside text. This key-and-colon spelling therefore
// identifies the new structural field, never a filename or provider message.
pub(crate) fn encoded_overlay(line: &[u8]) -> bool {
    const KEY: &[u8] = b"\"native_segments\"";
    line.windows(KEY.len()).enumerate().any(|(index, window)| {
        window == KEY
            && line[index + KEY.len()..]
                .iter()
                .find(|byte| !byte.is_ascii_whitespace())
                == Some(&b':')
    })
}

pub(crate) fn structural_overlay(line: &[u8]) -> bool {
    fn contains(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(fields) => fields
                .iter()
                .any(|(key, value)| key == "native_segments" || contains(value)),
            serde_json::Value::Array(values) => values.iter().any(contains),
            _ => false,
        }
    }
    serde_json::from_slice(line).is_ok_and(|value| contains(&value))
}
