//! Multi-rename live preview: pure transforms over ordered basenames.
//!
//! Computes destination names and status (`Ok` / `Unchanged` / `Collision` /
//! `Invalid`) from [`MultiRenameRules`]. No VFS writes.
//!
//! Order per name (UX-11): the rename mask builds the new name from the old
//! one (`[N]` name without extension, `[E]` extension, `[C]` counter); then
//! Search/Replace runs on the result (literal or regex); then any `[C]` the
//! replacement introduced expands; then the case transform.

use std::collections::{HashMap, HashSet};

use regex::Regex;

pub(crate) mod image;
mod mask;

pub(crate) use image::ImageMetadata;
pub(crate) use mask::Modified;
pub use quickthorn_api::{
    MultiRenameCase as CaseTransform, MultiRenameRulesSnapshot as MultiRenameRules,
};

/// Per-row preview status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewStatus {
    Ok,
    Unchanged,
    Collision,
    Invalid,
}

/// One preview row: source basename → proposed destination + status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRow {
    pub source: String,
    pub destination: String,
    pub status: PreviewStatus,
    /// Information about missing image fields. It does not block Apply.
    pub note: Option<String>,
}

/// Compute a multi-rename preview for `sources` in selection order.
///
/// `existing` is an optional set of sibling basenames already present under
/// the parent directory. Names that appear in `sources` are participants and
/// do not count as blocking occupants.
pub fn preview(
    sources: &[&str],
    existing: Option<&[&str]>,
    rules: &MultiRenameRules,
) -> Vec<PreviewRow> {
    let folders = vec![0; sources.len()];
    preview_in_folders(sources, &folders, &[existing.unwrap_or(&[])], rules)
}

/// [`preview`] for sources from several folders (fed find results, UX-10):
/// `folders[i]` indexes the folder `sources[i]` lives in, and
/// `existing[folder]` that folder's current basenames. Two names collide
/// only in the same folder; the `[C]` counter runs across every source in
/// order, as in a one-folder rename.
pub fn preview_in_folders(
    sources: &[&str],
    folders: &[usize],
    existing: &[&[&str]],
    rules: &MultiRenameRules,
) -> Vec<PreviewRow> {
    let Ok(program) = RenameProgram::compile(rules) else {
        return sources
            .iter()
            .map(|source| PreviewRow {
                source: (*source).to_owned(),
                destination: (*source).to_owned(),
                status: PreviewStatus::Invalid,
                note: None,
            })
            .collect();
    };
    let drafts = sources
        .iter()
        .enumerate()
        .map(|(index, source)| program.draft(source, "", None, None, index))
        .collect::<Vec<_>>();
    validate_destinations(sources, folders, existing, &drafts)
}

pub(crate) fn validate_destinations(
    sources: &[&str],
    folders: &[usize],
    existing: &[&[&str]],
    drafts: &[DraftName],
) -> Vec<PreviewRow> {
    let folder_of = |i: usize| folders.get(i).copied().unwrap_or(0);

    let mut dest_counts: HashMap<(usize, &str), usize> = HashMap::new();
    for (i, draft) in drafts.iter().enumerate() {
        *dest_counts
            .entry((folder_of(i), draft.destination.as_str()))
            .or_insert(0) += 1;
    }

    let participants: HashSet<(usize, &str)> = sources
        .iter()
        .enumerate()
        .map(|(i, source)| (folder_of(i), *source))
        .collect();
    let blocking: HashSet<(usize, &str)> = existing
        .iter()
        .enumerate()
        .flat_map(|(folder, names)| names.iter().map(move |name| (folder, *name)))
        .filter(|key| !participants.contains(key))
        .collect();

    sources
        .iter()
        .zip(drafts)
        .enumerate()
        .map(|(i, (source, draft))| {
            let destination = &draft.destination;
            let status = row_status(source, (folder_of(i), destination), &dest_counts, &blocking);
            PreviewRow {
                source: (*source).to_owned(),
                destination: destination.clone(),
                status,
                note: draft.note.clone(),
            }
        })
        .collect()
}

/// How Search/Replace matches, compiled once per preview.
enum Search {
    None,
    Literal,
    Regex(Regex),
}

impl Search {
    fn compile(rules: &MultiRenameRules) -> Result<Self, regex::Error> {
        Ok(if rules.search.is_empty() {
            Self::None
        } else if rules.regex {
            Self::Regex(Regex::new(&rules.search)?)
        } else {
            Self::Literal
        })
    }
}

pub(crate) struct DraftName {
    pub(crate) destination: String,
    pub(crate) note: Option<String>,
}

pub(crate) struct RenameProgram {
    mask: mask::Mask,
    search: Search,
    rules: MultiRenameRules,
}

impl RenameProgram {
    pub(crate) fn compile(rules: &MultiRenameRules) -> Result<Self, String> {
        if rules.counter_width > 4096 {
            return Err("counter width exceeds 4096 characters".to_owned());
        }
        Ok(Self {
            mask: mask::Mask::compile(&rules.mask)?,
            search: Search::compile(rules)
                .map_err(|error| format!("search is not a valid regular expression: {error}"))?,
            rules: rules.clone(),
        })
    }

    pub(crate) fn uses_image(&self) -> bool {
        self.mask.uses_image
    }

    pub(crate) fn uses_modified(&self) -> bool {
        self.mask.uses_modified
    }

    pub(crate) fn draft(
        &self,
        source: &str,
        parent: &str,
        modified: Option<Modified>,
        image: Option<&ImageMetadata>,
        index: usize,
    ) -> DraftName {
        let rules = &self.rules;
        let value = rules
            .counter_start
            .saturating_add(rules.counter_step.saturating_mul(index as u64));
        let counter = format!("{value:0width$}", width = rules.counter_width);
        let (masked, missing) = self.mask.expand(source, parent, &counter, modified, image);
        let after_search = match &self.search {
            Search::None => masked,
            Search::Literal => replace_all_literal(&masked, &rules.search, &rules.replace),
            Search::Regex(regex) => regex
                .replace_all(&masked, rules.replace.as_str())
                .into_owned(),
        };
        let expanded = after_search.replace("[C]", &counter);
        DraftName {
            destination: apply_case(&expanded, rules.case),
            note: missing.then(|| "Some requested image metadata is unavailable".to_owned()),
        }
    }
}

/// Split `name` into (name without extension, extension without the dot).
/// A leading dot is part of the name (`.bashrc` has no extension).
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

fn replace_all_literal(haystack: &str, search: &str, replace: &str) -> String {
    let mut out = String::new();
    let mut rest = haystack;
    while let Some(i) = rest.find(search) {
        out.push_str(&rest[..i]);
        out.push_str(replace);
        rest = &rest[i + search.len()..];
    }
    out.push_str(rest);
    out
}

fn apply_case(s: &str, case: CaseTransform) -> String {
    match case {
        CaseTransform::None => s.to_owned(),
        CaseTransform::Upper => s.to_uppercase(),
        CaseTransform::Lower => s.to_lowercase(),
        CaseTransform::Title => title_case(s),
    }
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out: String = first.to_uppercase().collect();
            out.extend(chars.flat_map(|c| c.to_lowercase()));
            out
        }
    }
}

fn row_status(
    source: &str,
    (folder, destination): (usize, &str),
    dest_counts: &HashMap<(usize, &str), usize>,
    blocking: &HashSet<(usize, &str)>,
) -> PreviewStatus {
    if !valid_rename_basename(destination) {
        return PreviewStatus::Invalid;
    }
    let dup = dest_counts
        .get(&(folder, destination))
        .copied()
        .unwrap_or(0)
        > 1;
    if dup || blocking.contains(&(folder, destination)) {
        return PreviewStatus::Collision;
    }
    if destination == source {
        PreviewStatus::Unchanged
    } else {
        PreviewStatus::Ok
    }
}

/// One basename, shared with the single-file rename command.
pub(crate) fn valid_rename_basename(name: &str) -> bool {
    !name.trim().is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{ListOptions, VPath, VfsProvider};

    fn rules(
        search: &str,
        replace: &str,
        start: u64,
        step: u64,
        width: usize,
        case: CaseTransform,
    ) -> MultiRenameRules {
        MultiRenameRules {
            mask: String::new(),
            regex: false,
            search: search.to_owned(),
            replace: replace.to_owned(),
            counter_start: start,
            counter_step: step,
            counter_width: width,
            case,
        }
    }

    /// Derive expected padded counter tokens from the same start/step/width
    /// the rules use — never hard-code padded strings from a brief.
    fn counter_token(start: u64, step: u64, width: usize, index: u64) -> String {
        let value = start + step * index;
        format!("{value:0width$}", width = width)
    }

    fn apply_sr_and_counter(source: &str, rules: &MultiRenameRules, index: u64) -> String {
        let after_sr = if rules.search.is_empty() {
            source.to_owned()
        } else {
            // Same non-overlapping literal replace the production code must use.
            let mut out = String::new();
            let mut rest = source;
            while let Some(i) = rest.find(&rules.search) {
                out.push_str(&rest[..i]);
                out.push_str(&rules.replace);
                rest = &rest[i + rules.search.len()..];
            }
            out.push_str(rest);
            out
        };
        let token = counter_token(
            rules.counter_start,
            rules.counter_step,
            rules.counter_width,
            index,
        );
        after_sr.replace("[C]", &token)
    }

    fn title_case(s: &str) -> String {
        let mut chars = s.chars();
        match chars.next() {
            None => String::new(),
            Some(first) => {
                let mut out: String = first.to_uppercase().collect();
                out.extend(chars.flat_map(|c| c.to_lowercase()));
                out
            }
        }
    }

    fn sibling_basenames(vfs: &FakeVfs, parent: &str) -> Vec<String> {
        let path = VPath::parse(parent).expect("parent path");
        vfs.list(&path, ListOptions::default())
            .expect("list")
            .map(|r| r.expect("entry").name.display().to_owned())
            .collect()
    }

    /// UX-10: fed find results span folders. The same new name in two
    /// folders is not a collision; the same new name twice in one folder,
    /// or onto an occupant of that folder, is.
    #[test]
    fn preview_in_folders_checks_collisions_per_folder() {
        let r = rules("a", "b", 1, 1, 1, CaseTransform::None);
        let rows = preview_in_folders(
            &["a.txt", "a.txt", "x.a", "x.b"],
            &[0, 1, 1, 1],
            &[&[], &["b.txt"]],
            &r,
        );
        let statuses: Vec<PreviewStatus> = rows.iter().map(|row| row.status).collect();
        assert_eq!(
            statuses,
            vec![
                PreviewStatus::Ok,
                PreviewStatus::Collision,
                PreviewStatus::Collision,
                PreviewStatus::Collision,
            ]
        );
    }

    #[test]
    fn search_replace_all_non_overlapping_occurrences() {
        let source = "xxYYxxYYzz";
        let r = rules("xx", "A", 1, 1, 1, CaseTransform::None);
        let expected = apply_sr_and_counter(source, &r, 0);
        assert_ne!(expected, source, "fixture must change the name");

        let rows = preview(&[source], None, &r);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, source);
        assert_eq!(rows[0].destination, expected);
        assert_eq!(rows[0].status, PreviewStatus::Ok);
    }

    #[test]
    fn counter_expands_bracket_c_in_selection_order() {
        let sources = ["a.txt", "b.txt"];
        let r = rules(".txt", "_[C].txt", 1, 1, 2, CaseTransform::None);
        let expected: Vec<String> = sources
            .iter()
            .enumerate()
            .map(|(i, src)| apply_sr_and_counter(src, &r, i as u64))
            .collect();
        assert_ne!(
            expected[0], expected[1],
            "fixture must produce distinct destinations"
        );

        let rows = preview(&sources, None, &r);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].destination, expected[0]);
        assert_eq!(rows[1].destination, expected[1]);
        assert_eq!(rows[0].status, PreviewStatus::Ok);
        assert_eq!(rows[1].status, PreviewStatus::Ok);
    }

    #[test]
    fn case_transforms_apply_after_search_replace_and_counter() {
        let source = "ab.txt";
        let r_base = rules("ab", "cd_[C]", 7, 1, 1, CaseTransform::None);
        let expanded = apply_sr_and_counter(source, &r_base, 0);

        let upper = preview(
            &[source],
            None,
            &rules("ab", "cd_[C]", 7, 1, 1, CaseTransform::Upper),
        );
        assert_eq!(upper[0].destination, expanded.to_uppercase());

        let lower = preview(
            &[source],
            None,
            &rules("ab", "cd_[C]", 7, 1, 1, CaseTransform::Lower),
        );
        assert_eq!(lower[0].destination, expanded.to_lowercase());

        let title_expected = title_case(&expanded);
        assert_ne!(title_expected, expanded.to_uppercase());
        assert_ne!(title_expected, expanded.to_lowercase());

        let title = preview(
            &[source],
            None,
            &rules("ab", "cd_[C]", 7, 1, 1, CaseTransform::Title),
        );
        assert_eq!(title[0].destination, title_expected);
    }

    #[test]
    fn duplicate_destinations_are_collision() {
        // Identical source basenames → identical destinations under identity rules.
        let sources = ["twin.txt", "twin.txt"];
        let r = rules("", "", 1, 1, 1, CaseTransform::None);
        let expected = apply_sr_and_counter(sources[0], &r, 0);
        assert_eq!(expected, apply_sr_and_counter(sources[1], &r, 1));

        let rows = preview(&sources, None, &r);
        assert_eq!(rows[0].destination, expected);
        assert_eq!(rows[1].destination, expected);
        assert_eq!(rows[0].status, PreviewStatus::Collision);
        assert_eq!(rows[1].status, PreviewStatus::Collision);
    }

    #[test]
    fn empty_destination_is_invalid() {
        let source = "delete_me";
        let r = rules("delete_me", "", 1, 1, 1, CaseTransform::None);
        let expected = apply_sr_and_counter(source, &r, 0);
        assert!(expected.is_empty(), "fixture must yield empty destination");

        let rows = preview(&[source], None, &r);
        assert_eq!(rows[0].destination, expected);
        assert_eq!(rows[0].status, PreviewStatus::Invalid);
    }

    #[test]
    fn unchanged_when_transform_leaves_name() {
        let source = "same.txt";
        let r = rules("", "", 1, 1, 1, CaseTransform::None);
        let expected = apply_sr_and_counter(source, &r, 0);
        assert_eq!(expected, source);

        let rows = preview(&[source], None, &r);
        assert_eq!(rows[0].destination, expected);
        assert_eq!(rows[0].status, PreviewStatus::Unchanged);
    }

    #[test]
    fn existing_non_participant_destination_is_collision() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .file("/occupied.txt", 1)
            .build();
        let existing = sibling_basenames(&vfs, "/");
        assert!(
            existing.iter().any(|n| n == "occupied.txt"),
            "FakeVfs parent must contain the blocking sibling"
        );
        assert!(
            existing.iter().any(|n| n == "a.txt"),
            "source must exist in parent listing"
        );
        let existing_refs: Vec<&str> = existing.iter().map(String::as_str).collect();

        let sources = ["a.txt"];
        let r = rules("a.txt", "occupied.txt", 1, 1, 1, CaseTransform::None);
        let expected = apply_sr_and_counter(sources[0], &r, 0);
        assert_eq!(expected, "occupied.txt");
        assert!(
            !sources.contains(&expected.as_str()),
            "occupied.txt must not be a rename participant"
        );

        let rows = preview(&sources, Some(&existing_refs), &r);
        assert_eq!(rows[0].destination, expected);
        assert_eq!(rows[0].status, PreviewStatus::Collision);
    }

    #[test]
    fn existing_participant_names_do_not_block_identity_preview() {
        // Without participant exclusion, identity destinations that already
        // exist under the parent would be marked Collision. Both sources are
        // participants, so Unchanged must win.
        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .build();
        let existing = sibling_basenames(&vfs, "/");
        let existing_refs: Vec<&str> = existing.iter().map(String::as_str).collect();
        let sources = ["a.txt", "b.txt"];
        assert!(
            existing_refs.contains(&"a.txt") && existing_refs.contains(&"b.txt"),
            "both participants must appear in FakeVfs listing"
        );

        let r = rules("", "", 1, 1, 1, CaseTransform::None);
        let rows = preview(&sources, Some(&existing_refs), &r);
        assert_eq!(rows[0].destination, "a.txt");
        assert_eq!(rows[1].destination, "b.txt");
        assert_eq!(rows[0].status, PreviewStatus::Unchanged);
        assert_eq!(rows[1].status, PreviewStatus::Unchanged);
    }

    /// UX-11: the mask builds the name from `[N]`, `[E]` and `[C]`.
    #[test]
    fn mask_builds_names_from_name_extension_and_counter() {
        let r = MultiRenameRules {
            mask: "[N]_[C].[E]".into(),
            counter_width: 2,
            ..MultiRenameRules::default()
        };
        let rows = preview(&["photo.jpg", "notes", ".bashrc", "a.tar.gz"], None, &r);
        let destinations: Vec<&str> = rows.iter().map(|row| row.destination.as_str()).collect();
        assert_eq!(
            destinations,
            vec!["photo_01.jpg", "notes_02", ".bashrc_03", "a.tar_04.gz"]
        );
    }

    /// UX-11: Search/Replace runs on the masked name, and case runs last.
    #[test]
    fn mask_then_search_replace_then_case() {
        let r = MultiRenameRules {
            mask: "x-[N].[E]".into(),
            search: "x-".into(),
            replace: "y_".into(),
            case: CaseTransform::Upper,
            ..MultiRenameRules::default()
        };
        let rows = preview(&["a.txt"], None, &r);
        assert_eq!(rows[0].destination, "Y_A.TXT");
    }

    /// UX-11: regex search with capture groups in the replacement.
    #[test]
    fn regex_search_replaces_with_capture_groups() {
        let r = MultiRenameRules {
            search: r"^(\w+)-(\d+)".into(),
            replace: "$2-$1".into(),
            regex: true,
            ..MultiRenameRules::default()
        };
        let rows = preview(&["report-2024.pdf", "plain.txt"], None, &r);
        assert_eq!(rows[0].destination, "2024-report.pdf");
        assert_eq!(rows[0].status, PreviewStatus::Ok);
        assert_eq!(rows[1].destination, "plain.txt");
        assert_eq!(rows[1].status, PreviewStatus::Unchanged);

        // The same text without the regex toggle is a literal search.
        let literal = MultiRenameRules { regex: false, ..r };
        assert_eq!(
            preview(&["report-2024.pdf"], None, &literal)[0].destination,
            "report-2024.pdf"
        );
    }

    #[test]
    fn invalid_regex_marks_every_row_invalid() {
        let r = MultiRenameRules {
            search: "(".into(),
            regex: true,
            ..MultiRenameRules::default()
        };
        let rows = preview(&["a.txt"], None, &r);
        assert_eq!(rows[0].status, PreviewStatus::Invalid);
        assert_eq!(rows[0].destination, "a.txt");
    }
}
