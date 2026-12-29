//! Private error boundaries for the two externally tagged import-query payloads.
//! The outer Query derive still owns every other variant and its diagnostics.
use crate::FavoritesImportStatus;
use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use std::{cell::Cell, fmt};

#[derive(Clone, Copy)]
enum Kind {
    Preview,
    Matches,
}
impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Preview => "FavoritesImportPreview",
            Self::Matches => "FavoritesImportConnectionMatches",
        }
    }
    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Preview => &["preview", "offset", "len", "status"],
            Self::Matches => &["preview", "candidate", "offset", "len"],
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Payload,
    Preview,
    Candidate,
    Offset,
    Len,
    Status,
}
impl Field {
    fn guidance(self) -> &'static str {
        match self {
            Self::Payload => "payload must be an object or a field sequence",
            Self::Preview => "field preview must be one string",
            Self::Candidate => "field candidate must be one string",
            Self::Offset => "field offset must be an unsigned 64-bit integer, at most once",
            Self::Len => "field len must be an unsigned 32-bit integer, at most once",
            Self::Status => {
                "field status must be null or a known favorites import status, at most once"
            }
        }
    }
}

struct Payload {
    preview: String,
    candidate: String,
    offset: u64,
    len: u32,
    status: Option<FavoritesImportStatus>,
}
struct PayloadVisitor<'a> {
    kind: Kind,
    field: &'a Cell<Field>,
}
impl<'de> Visitor<'de> for PayloadVisitor<'_> {
    type Value = Payload;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a favorites import query object or field sequence")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Payload, A::Error> {
        self.field.set(Field::Preview);
        let preview = seq
            .next_element()?
            .ok_or_else(|| A::Error::custom("missing preview"))?;
        let candidate = if matches!(self.kind, Kind::Matches) {
            self.field.set(Field::Candidate);
            seq.next_element()?
                .ok_or_else(|| A::Error::custom("missing candidate"))?
        } else {
            String::new()
        };
        self.field.set(Field::Offset);
        let offset = seq.next_element()?.unwrap_or_default();
        self.field.set(Field::Len);
        let len = seq
            .next_element()?
            .unwrap_or_else(crate::favorite_window_len);
        let status = if matches!(self.kind, Kind::Preview) {
            self.field.set(Field::Status);
            seq.next_element()?.unwrap_or_default()
        } else {
            None
        };
        self.field.set(Field::Payload);
        if seq.next_element::<IgnoredAny>()?.is_some() {
            return Err(A::Error::custom("too many import query fields"));
        }
        Ok(Payload {
            preview,
            candidate,
            offset,
            len,
            status,
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Payload, A::Error> {
        let mut preview = None;
        let mut candidate = None;
        let mut offset = None;
        let mut len = None;
        let mut status = None;
        while let Some(key) = map.next_key::<String>()? {
            let field = match key.as_str() {
                "preview" => Field::Preview,
                "candidate" if matches!(self.kind, Kind::Matches) => Field::Candidate,
                "offset" => Field::Offset,
                "len" => Field::Len,
                "status" if matches!(self.kind, Kind::Preview) => Field::Status,
                _ => Field::Payload,
            };
            self.field.set(field);
            match field {
                Field::Preview if preview.is_none() => preview = Some(map.next_value()?),
                Field::Candidate if candidate.is_none() => candidate = Some(map.next_value()?),
                Field::Offset if offset.is_none() => offset = Some(map.next_value()?),
                Field::Len if len.is_none() => len = Some(map.next_value()?),
                Field::Status if status.is_none() => status = Some(map.next_value()?),
                Field::Payload => {
                    let _: IgnoredAny = map.next_value()?;
                }
                _ => return Err(A::Error::custom("duplicate import query field")),
            }
            self.field.set(Field::Payload);
        }
        let preview = preview.ok_or_else(|| {
            self.field.set(Field::Preview);
            A::Error::custom("missing import preview identity")
        })?;
        let candidate = if matches!(self.kind, Kind::Matches) {
            candidate.ok_or_else(|| {
                self.field.set(Field::Candidate);
                A::Error::custom("missing import candidate identity")
            })?
        } else {
            String::new()
        };
        Ok(Payload {
            preview,
            candidate,
            offset: offset.unwrap_or_default(),
            len: len.unwrap_or_else(crate::favorite_window_len),
            status: status.unwrap_or_default(),
        })
    }
}

fn payload<'de, D: Deserializer<'de>>(deserializer: D, kind: Kind) -> Result<Payload, D::Error> {
    let field = Cell::new(Field::Payload);
    deserializer
        .deserialize_struct(
            kind.name(),
            kind.fields(),
            PayloadVisitor {
                kind,
                field: &field,
            },
        )
        .map_err(|_| {
            D::Error::custom(format!(
                "Invalid {} query: {}",
                kind.name(),
                field.get().guidance()
            ))
        })
}

pub(super) fn preview<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<(String, u64, u32, Option<FavoritesImportStatus>), D::Error> {
    let fields = payload(deserializer, Kind::Preview)?;
    Ok((fields.preview, fields.offset, fields.len, fields.status))
}

pub(super) fn connection_matches<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<(String, String, u64, u32), D::Error> {
    let fields = payload(deserializer, Kind::Matches)?;
    Ok((fields.preview, fields.candidate, fields.offset, fields.len))
}
