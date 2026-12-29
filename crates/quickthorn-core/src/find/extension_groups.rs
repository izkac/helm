//! The find extension-group table: versioned structured core data
//! ([`extension_groups.toml`](./extension_groups.toml), embedded at build
//! time; its header documents the schema and carries an example group),
//! loaded and checked once, published by `Query::FindExtensionGroups` and
//! applied by `find.start` `extension_groups` (see
//! [`quickthorn_api::FindExtensionGroup`] for the matching rule).

use std::collections::HashSet;
use std::sync::OnceLock;

use quickthorn_api::{FindCriteriaProblem, FindExtensionGroupTable};

use crate::error::{CoreError, Result};

/// The table's schema version this core reads.
pub const EXTENSION_GROUPS_SCHEMA_VERSION: u32 = 1;

const TABLE_TOML: &str = include_str!("extension_groups.toml");

/// Parse and check a table (schema in the data file's header).
fn parse(text: &str) -> std::result::Result<FindExtensionGroupTable, String> {
    let table: FindExtensionGroupTable = toml::from_str(text).map_err(|err| err.to_string())?;
    if table.schema_version != EXTENSION_GROUPS_SCHEMA_VERSION {
        return Err(format!(
            "schema_version {} (this core reads {EXTENSION_GROUPS_SCHEMA_VERSION})",
            table.schema_version
        ));
    }
    let mut ids = HashSet::new();
    for group in &table.groups {
        let id_ok = !group.id.is_empty()
            && group.id.len() <= quickthorn_api::FIND_EXTENSION_GROUP_ID_MAX_BYTES
            && group
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !id_ok || !ids.insert(group.id.as_str()) {
            return Err(format!("group id `{}` is malformed or repeated", group.id));
        }
        if group.label.trim().is_empty() || group.extensions.is_empty() {
            return Err(format!("group `{}` needs a label and extensions", group.id));
        }
        let mut seen = HashSet::new();
        for extension in &group.extensions {
            let well_formed = extension.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
            if !well_formed || !seen.insert(extension.as_str()) {
                return Err(format!(
                    "extension `{extension}` of `{}` is malformed or repeated",
                    group.id
                ));
            }
        }
    }
    Ok(table)
}

/// The shipped table, loaded once. A malformed table (a build that shipped
/// broken data — `the_shipped_table_parses` guards against it) is an error,
/// never an empty table that would silently match nothing.
pub fn extension_group_table() -> Result<&'static FindExtensionGroupTable> {
    static TABLE: OnceLock<std::result::Result<FindExtensionGroupTable, String>> = OnceLock::new();
    TABLE
        .get_or_init(|| parse(TABLE_TOML))
        .as_ref()
        .map_err(|reason| CoreError::InvalidArguments {
            id: "find.extension_groups".to_owned(),
            message: format!("the built-in extension group table is malformed: {reason}"),
        })
}

/// The extensions of the groups `ids` names (union, in table order), for
/// `find.start`. An id the table does not have is a field error on
/// `extension_groups[i]`.
pub(crate) fn extensions_of(ids: &[String]) -> Result<Vec<String>> {
    let table = extension_group_table()?;
    let mut extensions: Vec<String> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let group = table
            .groups
            .iter()
            .find(|group| group.id == *id)
            .ok_or_else(|| CoreError::InvalidFindCriteria {
                field: format!("extension_groups[{index}]"),
                problem: FindCriteriaProblem::InvalidValue,
                reason: format!(
                    "no extension group `{id}`; known: {}",
                    table
                        .groups
                        .iter()
                        .map(|group| group.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })?;
        for extension in &group.extensions {
            if !extensions.contains(extension) {
                extensions.push(extension.clone());
            }
        }
    }
    Ok(extensions)
}

/// Whether `name` has one of `extensions` (lowercase): it ends in `.` + the
/// extension, compared ASCII case-insensitively, with at least one char
/// before that dot. Allocation-free.
pub(crate) fn has_extension(name: &str, extensions: &[String]) -> bool {
    let name = name.as_bytes();
    extensions.iter().any(|extension| {
        let extension = extension.as_bytes();
        name.len() > extension.len() + 1
            && name[name.len() - extension.len() - 1] == b'.'
            && name[name.len() - extension.len()..].eq_ignore_ascii_case(extension)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[test]
    fn the_shipped_table_parses() {
        let table = extension_group_table().expect("shipped table is valid");
        assert_eq!(table.schema_version, EXTENSION_GROUPS_SCHEMA_VERSION);
        assert!(!table.groups.is_empty());
    }

    #[test]
    fn a_malformed_or_future_table_is_refused() {
        for text in [
            "schema_version = 2\ngroups = []",
            "schema_version = 1\n[[groups]]\nid = \"Bad Id\"\nlabel = \"x\"\nextensions = [\"a\"]",
            "schema_version = 1\n[[groups]]\nid = \"a\"\nlabel = \"x\"\nextensions = [\".png\"]",
            "schema_version = 1\n[[groups]]\nid = \"a\"\nlabel = \"x\"\nextensions = [\"PNG\"]",
            "schema_version = 1\n[[groups]]\nid = \"a\"\nlabel = \"x\"\nextensions = []",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn extension_matching_is_a_case_insensitive_suffix_after_a_stem() {
        let extensions = vec!["png".to_owned(), "tar.gz".to_owned()];
        for (name, expected) in [
            ("a.png", true),
            ("A.PNG", true),
            (".png", false),
            ("png", false),
            ("apng", false),
            ("x.tar.gz", true),
            ("x.gz", false),
            ("a.png.bak", false),
        ] {
            assert_eq!(has_extension(name, &extensions), expected, "{name}");
        }
    }
}
