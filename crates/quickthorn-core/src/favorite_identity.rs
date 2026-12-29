//! Exact target guards. These never resolve, canonicalize or display a path.
use std::hash::{Hash, Hasher};

use quickthorn_api::{FavoritePathSegment, FavoriteRecord, FavoriteTarget};
use serde::{Deserialize, Serialize};

use crate::favorites::{invalid, validate_target, FavoriteError};

/// Stable v1 identity binding, confined to the machine-local state document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FavoriteTargetDigest(String);

impl FavoriteTargetDigest {
    pub fn for_target(target: &FavoriteTarget) -> Result<Self, FavoriteError> {
        validate_target(target)?;
        let FavoriteTarget::Local { segments } = target else {
            return Err(invalid(
                "target",
                "Identity requires a literal local folder",
            ));
        };
        let mut hash = blake3::Hasher::new();
        hash.update(b"helm.favorite-local-target.v1\0");
        let count =
            u32::try_from(segments.len()).map_err(|_| invalid("target", "Too many components"))?;
        hash.update(&count.to_le_bytes());
        for segment in segments {
            let (tag, bytes) = match segment {
                FavoritePathSegment::Text { value } => (0, value.as_bytes().to_vec()),
                FavoritePathSegment::Native { encoding, hex } => {
                    // Validation above checks the current OS encoding and exact component.
                    let tag = match encoding.as_str() {
                        "unix-bytes" => 1,
                        "windows-utf16le" => 2,
                        _ => return Err(invalid("target", "Unsupported native encoding")),
                    };
                    let bytes = hex
                        .as_bytes()
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| {
                            let digits = std::str::from_utf8(pair)
                                .map_err(|error| invalid("target", error.to_string()))?;
                            u8::from_str_radix(digits, 16)
                                .map_err(|error| invalid("target", error.to_string()))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    (tag, bytes)
                }
            };
            hash.update(&[tag]);
            let len =
                u32::try_from(bytes.len()).map_err(|_| invalid("target", "Component too long"))?;
            hash.update(&len.to_le_bytes());
            hash.update(&bytes);
        }
        Ok(Self(format!("blake3:{}", hash.finalize().to_hex())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for FavoriteTargetDigest {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 71
            && value.starts_with("blake3:")
            && value.as_bytes()[7..]
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            Ok(Self(value))
        } else {
            Err("invalid favorite target digest")
        }
    }
}
impl From<FavoriteTargetDigest> for String {
    fn from(value: FavoriteTargetDigest) -> Self {
        value.0
    }
}

/// Small session-local activation fence for every favorite kind. Metadata and
/// arrival presets do not participate; each exact typed target does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FavoriteHealthTargetGuard([u8; 32]);

impl FavoriteHealthTargetGuard {
    pub fn for_record(record: &FavoriteRecord) -> Self {
        struct TargetHasher(blake3::Hasher);
        impl Hasher for TargetHasher {
            fn finish(&self) -> u64 {
                let digest = self.0.finalize();
                let bytes = digest.as_bytes();
                u64::from_le_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ])
            }
            fn write(&mut self, bytes: &[u8]) {
                self.0.update(bytes);
            }
        }
        let mut hash = TargetHasher(blake3::Hasher::new());
        record.kind().hash(&mut hash);
        for place in record.place.targets() {
            place.target.hash(&mut hash);
        }
        Self(*hash.0.finalize().as_bytes())
    }
}
