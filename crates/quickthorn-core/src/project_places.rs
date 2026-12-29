//! Strict, read-only validation and literal targets for `.quickthorn/places.toml`.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use quickthorn_api::{
    ProjectPlaceDefinition, ProjectPlacesDiagnostic, ProjectPlacesDocument, ProjectPlacesField,
    PROJECT_PLACES_MAX_DIAGNOSTICS, PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES,
    PROJECT_PLACES_MAX_ENTRIES, PROJECT_PLACES_MAX_FILE_BYTES, PROJECT_PLACES_MAX_GROUPS,
    PROJECT_PLACES_MAX_GROUP_BYTES, PROJECT_PLACES_MAX_LABEL_BYTES,
    PROJECT_PLACES_MAX_SEGMENT_BYTES, PROJECT_PLACES_MAX_TARGET_BYTES,
    PROJECT_PLACES_MAX_TARGET_SEGMENTS, PROJECT_PLACES_VERSION,
};
use quickthorn_vfs::{VPath, VfsName};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use toml::Spanned;

type Table = BTreeMap<String, Spanned<Value>>;

// Retain spans through arrays/tables so semantic errors need no source-text
// scanning or raw TOML error rendering. Do not enable toml's `unbounded`
// feature: its 80-step counters do not cover dotted-key expansion.
enum Value {
    Integer(i64),
    String(String),
    Array(Vec<Spanned<Value>>),
    Table(Table),
    Other,
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;
        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = Value;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a TOML value")
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
                Ok(Value::Integer(value))
            }

            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Value, E> {
                Ok(Value::Other)
            }

            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Value, E> {
                Ok(Value::Other)
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
                Ok(Value::String(value.to_owned()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
                Ok(Value::String(value))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(Value::Array(values))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
                let mut values = BTreeMap::new();
                while let Some(key) = map.next_key::<String>()? {
                    // TOML represents datetimes as a private one-field map,
                    // whose synthetic value has no source span. No schema
                    // field accepts a datetime (or this key in a real table).
                    if key == "$__toml_private_datetime" {
                        map.next_value::<de::IgnoredAny>()?;
                        return Ok(Value::Other);
                    }
                    values.insert(key, map.next_value()?);
                }
                Ok(Value::Table(values))
            }
        }
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct Diagnostics<'a> {
    source: &'a str,
    items: Vec<ProjectPlacesDiagnostic>,
}

impl<'a> Diagnostics<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            items: Vec::new(),
        }
    }

    fn push(
        &mut self,
        index: Option<usize>,
        field: ProjectPlacesField,
        span: Option<Range<usize>>,
        parts: &[&str],
    ) {
        if self.items.len() == PROJECT_PLACES_MAX_DIAGNOSTICS {
            return;
        }
        let line = span.and_then(|span| {
            self.source.get(..span.start).and_then(|prefix| {
                u32::try_from(prefix.bytes().filter(|byte| *byte == b'\n').count() + 1).ok()
            })
        });
        self.items.push(ProjectPlacesDiagnostic {
            index: index.and_then(|index| u32::try_from(index).ok()),
            field,
            line,
            message: safe_message(parts),
        });
    }
}

fn spoofing_character(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

// Stream escaped text into the final bounded allocation. Never format an
// unbounded input/error string and truncate it afterwards.
pub(crate) fn safe_message(parts: &[&str]) -> String {
    let mut message = String::with_capacity(PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES);
    for ch in parts.iter().flat_map(|part| part.chars()) {
        if spoofing_character(ch) {
            for escaped in ch.escape_default() {
                if message.len() + escaped.len_utf8() > PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES {
                    return message;
                }
                message.push(escaped);
            }
        } else {
            if message.len() + ch.len_utf8() > PROJECT_PLACES_MAX_DIAGNOSTIC_BYTES {
                return message;
            }
            message.push(ch);
        }
    }
    message
}

// toml_edit 0.22.27 stops each of two counters at 80: inline containers, and
// the length of one dotted key. Implicit tables created for dotted components
// are not charged, so the expanded tree can be far deeper than either counter.
// Refuse that combined depth before recursive parsing or dropping.
const EXPANDED_NESTING_LIMIT: u32 = 80;

#[derive(Clone, Copy)]
struct NestFrame {
    base: u32,
    dots: u32,
    array: bool,
}

fn nest_depth(frame: NestFrame) -> u32 {
    frame.base.saturating_add(frame.dots)
}

fn push_container(stack: &mut Vec<NestFrame>, array: bool) -> bool {
    let Some(parent) = stack.last().copied() else {
        return true;
    };
    let base = nest_depth(parent).saturating_add(1);
    if base >= EXPANDED_NESTING_LIMIT {
        return true;
    }
    stack.push(NestFrame {
        base,
        dots: 0,
        array,
    });
    false
}

fn pop_container(stack: &mut Vec<NestFrame>) {
    if stack.len() > 1 {
        stack.pop();
    }
    if let Some(frame) = stack.last_mut() {
        frame.dots = 0;
    }
}

fn add_key_dot(stack: &mut [NestFrame]) -> bool {
    let Some(frame) = stack.last_mut() else {
        return true;
    };
    frame.dots = frame.dots.saturating_add(1);
    nest_depth(*frame) >= EXPANDED_NESTING_LIMIT
}

fn skip_line(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

fn skip_string(bytes: &[u8], index: usize) -> usize {
    let quote = bytes[index];
    let multiline = bytes.get(index + 1) == Some(&quote) && bytes.get(index + 2) == Some(&quote);
    let mut index = index + if multiline { 3 } else { 1 };
    while index < bytes.len() {
        if bytes[index] == b'\\' && quote == b'"' {
            index = index.saturating_add(2).min(bytes.len());
            continue;
        }
        if multiline {
            if bytes.get(index..index + 3) == Some(&[quote, quote, quote]) {
                return index + 3;
            }
        } else if bytes[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    index
}

fn skip_scalar(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len()
        && !matches!(
            bytes[index],
            b',' | b'}' | b']' | b'#' | b'\n' | b'\r' | b' ' | b'\t'
        )
    {
        index += 1;
    }
    index
}

fn take_header(bytes: &[u8], mut index: usize) -> Result<(usize, u32), ()> {
    index += 1;
    let mut depth = u32::from(bytes.get(index) == Some(&b'['));
    if depth == 1 {
        index += 1;
    }
    let mut in_component = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'"' || byte == b'\'' {
            if !in_component {
                depth = depth.saturating_add(1);
                if depth >= EXPANDED_NESTING_LIMIT {
                    return Err(());
                }
                in_component = true;
            }
            index = skip_string(bytes, index);
            continue;
        }
        if byte == b']' {
            index += 1;
            if bytes.get(index) == Some(&b']') {
                index += 1;
            }
            return Ok((index, depth));
        }
        if byte == b'.' {
            in_component = false;
            index += 1;
            continue;
        }
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if !in_component {
            depth = depth.saturating_add(1);
            if depth >= EXPANDED_NESTING_LIMIT {
                return Err(());
            }
            in_component = true;
        }
        index += 1;
    }
    Ok((index, depth))
}

pub(crate) fn expanded_nesting_exceeds(source: &str) -> bool {
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut stack = vec![NestFrame {
        base: 0,
        dots: 0,
        array: false,
    }];
    let mut key = true;
    let mut after_value = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'#' {
            index = skip_line(bytes, index);
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            index = skip_string(bytes, index);
            if !key {
                pop_dots_only(&mut stack);
                key = false;
                after_value = true;
            }
            continue;
        }
        if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
            index += 1;
            continue;
        }
        if byte == b'}' || byte == b']' {
            pop_container(&mut stack);
            key = false;
            after_value = true;
            index += 1;
            continue;
        }
        if after_value {
            if byte == b',' {
                key = !stack.last().is_some_and(|frame| frame.array);
                after_value = false;
                index += 1;
                continue;
            }
            key = true;
            after_value = false;
            continue;
        }
        if key && byte == b'[' && stack.len() == 1 {
            match take_header(bytes, index) {
                Ok((next, depth)) => {
                    if let Some(frame) = stack.last_mut() {
                        frame.base = depth;
                        frame.dots = 0;
                    }
                    index = next;
                }
                Err(()) => return true,
            }
            continue;
        }
        if byte == b'{' || byte == b'[' {
            if push_container(&mut stack, byte == b'[') {
                return true;
            }
            key = byte == b'{';
            after_value = false;
            index += 1;
            continue;
        }
        if key && byte == b'.' {
            if add_key_dot(&mut stack) {
                return true;
            }
            index += 1;
            continue;
        }
        if key && byte == b'=' {
            key = false;
            index += 1;
            continue;
        }
        if key {
            index += 1;
            continue;
        }
        index = skip_scalar(bytes, index);
        pop_dots_only(&mut stack);
        after_value = true;
    }
    false
}

fn pop_dots_only(stack: &mut [NestFrame]) {
    if let Some(frame) = stack.last_mut() {
        frame.dots = 0;
    }
}

/// Parse and validate the entire v1 document, or return bounded, display-safe
/// diagnostics. Success certifies literal target syntax, not filesystem/link
/// safety: discovery and activation must still perform their strict VFS probes.
/// No I/O, expansion, normalization or canonicalization is performed here.
pub fn parse_places(bytes: &[u8]) -> Result<ProjectPlacesDocument, Vec<ProjectPlacesDiagnostic>> {
    let mut diagnostics = Diagnostics::new("");
    if bytes.len() > PROJECT_PLACES_MAX_FILE_BYTES {
        diagnostics.push(
            None,
            ProjectPlacesField::File,
            None,
            &[
                "File exceeds ",
                &PROJECT_PLACES_MAX_FILE_BYTES.to_string(),
                " bytes",
            ],
        );
        return Err(diagnostics.items);
    }
    let source = match std::str::from_utf8(bytes) {
        Ok(source) => source,
        Err(_) => {
            diagnostics.push(
                None,
                ProjectPlacesField::File,
                None,
                &["File must be UTF-8"],
            );
            return Err(diagnostics.items);
        }
    };
    let mut diagnostics = Diagnostics::new(source);
    if expanded_nesting_exceeds(source) {
        diagnostics.push(
            None,
            ProjectPlacesField::File,
            None,
            &["Invalid TOML syntax or nesting limit exceeded"],
        );
        return Err(diagnostics.items);
    }
    let table: Table = match toml::from_str(source) {
        Ok(table) => table,
        Err(error) => {
            // Display includes raw excerpts, controls and potentially huge keys.
            // Use only the span; a fixed reason is sufficient for syntax errors.
            diagnostics.push(
                None,
                ProjectPlacesField::File,
                error.span(),
                &["Invalid TOML syntax or nesting limit exceeded"],
            );
            return Err(diagnostics.items);
        }
    };
    for (key, value) in &table {
        if key != "version" && key != "place" {
            diagnostics.push(
                None,
                ProjectPlacesField::File,
                Some(value.span()),
                &["Unknown field `", key, "`"],
            );
        }
    }
    let version = table.get("version");
    if !matches!(version.map(Spanned::get_ref), Some(Value::Integer(value)) if *value == i64::from(PROJECT_PLACES_VERSION))
    {
        diagnostics.push(
            None,
            ProjectPlacesField::Version,
            version.map(Spanned::span),
            &[
                "Required version must be integer ",
                &PROJECT_PLACES_VERSION.to_string(),
            ],
        );
    }
    let places = match table.get("place") {
        None => &[][..],
        Some(value) => match value.get_ref() {
            Value::Array(places) if places.len() <= PROJECT_PLACES_MAX_ENTRIES => places,
            _ => {
                diagnostics.push(
                    None,
                    ProjectPlacesField::Place,
                    Some(value.span()),
                    &[
                        "place must be an array of at most ",
                        &PROJECT_PLACES_MAX_ENTRIES.to_string(),
                        " tables",
                    ],
                );
                return Err(diagnostics.items);
            }
        },
    };
    if places
        .iter()
        .any(|place| !matches!(place.get_ref(), Value::Table(_)))
    {
        diagnostics.push(
            None,
            ProjectPlacesField::Place,
            table.get("place").map(Spanned::span),
            &["place must contain only tables"],
        );
    }
    let mut definitions = Vec::with_capacity(places.len());
    let mut groups = HashSet::new();
    let mut targets = HashSet::new();
    for (index, place) in places.iter().enumerate() {
        let Value::Table(fields) = place.get_ref() else {
            diagnostics.push(
                Some(index),
                ProjectPlacesField::Place,
                Some(place.span()),
                &["Each place must be a table"],
            );
            continue;
        };
        for (key, value) in fields {
            if key != "label" && key != "target" && key != "group" {
                diagnostics.push(
                    Some(index),
                    ProjectPlacesField::Place,
                    Some(value.span()),
                    &["Unknown field `", key, "`"],
                );
            }
        }
        let label = string_field(
            fields,
            "label",
            ProjectPlacesField::Label,
            index,
            place.span(),
            &mut diagnostics,
        );
        let target = string_field(
            fields,
            "target",
            ProjectPlacesField::Target,
            index,
            place.span(),
            &mut diagnostics,
        );
        let group = if fields.contains_key("group") {
            string_field(
                fields,
                "group",
                ProjectPlacesField::Group,
                index,
                place.span(),
                &mut diagnostics,
            )
        } else {
            None
        };
        if let Some(label) = label {
            if let Some(reason) = text_reason(label, PROJECT_PLACES_MAX_LABEL_BYTES) {
                diagnostics.push(
                    Some(index),
                    ProjectPlacesField::Label,
                    fields.get("label").map(Spanned::span),
                    &[reason],
                );
            }
        }
        if let Some(group) = group {
            let reason = text_reason(group, PROJECT_PLACES_MAX_GROUP_BYTES).or_else(|| {
                groups.insert(group);
                (groups.len() > PROJECT_PLACES_MAX_GROUPS).then_some("Too many distinct groups")
            });
            if let Some(reason) = reason {
                diagnostics.push(
                    Some(index),
                    ProjectPlacesField::Group,
                    fields.get("group").map(Spanned::span),
                    &[reason],
                );
            }
        }
        if let Some(target) = target {
            let reason = target_reason(target)
                .or_else(|| (!targets.insert(target)).then_some("Duplicate target"));
            if let Some(reason) = reason {
                diagnostics.push(
                    Some(index),
                    ProjectPlacesField::Target,
                    fields.get("target").map(Spanned::span),
                    &[reason],
                );
            }
        }
        if let (Some(label), Some(target)) = (label, target) {
            definitions.push(ProjectPlaceDefinition {
                label: label.to_owned(),
                target: target.to_owned(),
                group: group.map(str::to_owned),
            });
        }
    }
    if diagnostics.items.is_empty() {
        Ok(ProjectPlacesDocument {
            version: PROJECT_PLACES_VERSION,
            place: definitions,
        })
    } else {
        Err(diagnostics.items)
    }
}

fn string_field<'a>(
    fields: &'a Table,
    key: &str,
    field: ProjectPlacesField,
    index: usize,
    table_span: Range<usize>,
    diagnostics: &mut Diagnostics<'_>,
) -> Option<&'a str> {
    match fields.get(key) {
        Some(value) => match value.get_ref() {
            Value::String(value) => Some(value),
            _ => {
                diagnostics.push(
                    Some(index),
                    field,
                    Some(value.span()),
                    &["Field must be a string"],
                );
                None
            }
        },
        None => {
            diagnostics.push(
                Some(index),
                field,
                Some(table_span),
                &["Required field is missing"],
            );
            None
        }
    }
}

fn text_reason(value: &str, limit: usize) -> Option<&'static str> {
    if value.is_empty() || value.len() > limit {
        Some("Field is outside its UTF-8 byte limit")
    } else if value.trim().is_empty() {
        Some("Field must not be blank")
    } else if value.chars().any(spoofing_character) {
        Some("Field contains a control or bidirectional formatting character")
    } else {
        None
    }
}

/// Validate a literal project-relative target and append its segments to the
/// native logical root without expansion, normalization, or I/O. A whole `.`
/// returns the root unchanged. The root's native names are preserved exactly.
///
/// This revalidates caller input; a public document DTO alone is no validation
/// certificate. Success does not certify filesystem/link safety: activation
/// must still perform its strict VFS probes below the root.
/// Stable project-place identity. File order, labels and revisions do not participate.
pub fn place_identity(root: &VPath, relative: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    crate::favorite_local_target(root).hash(&mut hash);
    relative.hash(&mut hash);
    format!("project:{:016x}", hash.finish())
}

pub fn append_target(root: &VPath, target: &str) -> Result<VPath, &'static str> {
    if let Some(reason) = target_reason(target) {
        return Err(reason);
    }
    let mut path = root.clone();
    if target != "." {
        for segment in target.split('/') {
            path.push(VfsName::from(segment));
        }
    }
    Ok(path)
}

pub(crate) fn target_reason(target: &str) -> Option<&'static str> {
    if target == "." {
        return None;
    }
    if target.is_empty() || target.len() > PROJECT_PLACES_MAX_TARGET_BYTES {
        return Some("Target is outside its UTF-8 byte limit");
    }
    if target.starts_with('/') || target.starts_with(['~', '@', '$', '%']) {
        return Some("Target must be a literal root-relative path");
    }
    if target
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Some("Target contains a forbidden character");
    }
    for (index, segment) in target.split('/').enumerate() {
        if index >= PROJECT_PLACES_MAX_TARGET_SEGMENTS {
            return Some("Target has too many segments");
        }
        if segment.is_empty() || segment.len() > PROJECT_PLACES_MAX_SEGMENT_BYTES {
            return Some("Target segment is empty or exceeds its UTF-8 byte limit");
        }
        if segment == "." || segment == ".." {
            return Some("Target must not contain . or .. segments");
        }
        if segment.ends_with([' ', '.']) {
            return Some("Target segments must not end in space or dot");
        }
        let basename = segment.split('.').next().unwrap_or_default();
        if ["CON", "PRN", "AUX", "NUL"]
            .iter()
            .any(|name| basename.eq_ignore_ascii_case(name))
            || (basename.len() == 4
                && (basename.get(..3).is_some_and(|name| {
                    name.eq_ignore_ascii_case("COM") || name.eq_ignore_ascii_case("LPT")
                }))
                && matches!(basename.as_bytes().get(3), Some(b'1'..=b'9')))
        {
            return Some("Target contains a reserved device basename");
        }
    }
    None
}
