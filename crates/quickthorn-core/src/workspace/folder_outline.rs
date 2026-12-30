//! Lays ranked folder-search results out as one list of headings and entries.
//! Pure arithmetic over results the search already produced.
use quickthorn_api::{FolderOutlineSection, FolderOutlineSectionKind};

/// A ranked result: its match class, then an index the caller understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Entry {
    /// Index into the ranked folder list.
    Folder(usize),
    /// Index of the pair's record in saved order.
    Pair(usize),
}

pub(super) struct Section {
    pub kind: FolderOutlineSectionKind,
    /// Group ID and name.
    pub group: Option<(String, String)>,
    pub entries: Vec<(u8, Entry)>,
    pub eligible: u64,
    pub folded: bool,
}

impl Section {
    pub(super) fn new(kind: FolderOutlineSectionKind, entries: Vec<(u8, Entry)>) -> Self {
        Self {
            kind,
            group: None,
            entries,
            eligible: 0,
            folded: false,
        }
    }

    fn heading(&self) -> u64 {
        u64::from(matches!(
            self.kind,
            FolderOutlineSectionKind::Group | FolderOutlineSectionKind::Elsewhere
        ))
    }

    fn shown(&self) -> &[(u8, Entry)] {
        if self.folded {
            &[]
        } else {
            &self.entries
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Position {
    Heading(u32),
    Entry(Entry),
}

pub(super) struct Outline {
    pub total: u64,
    pub initial: Option<u64>,
    pub sections: Vec<FolderOutlineSection>,
    pub page: Vec<Position>,
}

/// `direct` is the last match class that is not a scattered-letters match.
pub(super) fn lay_out(sections: Vec<Section>, direct: u8, offset: u64, len: u32) -> Outline {
    let sections: Vec<_> = sections
        .into_iter()
        .filter(|section| !section.entries.is_empty())
        .collect();
    let end = offset.saturating_add(u64::from(len));
    let mut page = Vec::new();
    let mut described = Vec::with_capacity(sections.len());
    let mut at = 0u64;
    let mut initial = None;
    for (index, section) in sections.iter().enumerate() {
        let start = at;
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let heading = (section.heading() == 1).then_some(Position::Heading(index));
        for position in heading.into_iter().chain(
            section
                .shown()
                .iter()
                .map(|(_, entry)| Position::Entry(*entry)),
        ) {
            if (offset..end).contains(&at) {
                page.push(position);
            }
            at += 1;
        }
        // An open heading is not a place to stop; a folded one is.
        let first = if section.folded {
            start
        } else {
            start + section.heading()
        };
        initial = initial.or(Some(first));
        // A folder that matches directly is a better Enter than favorites that
        // only match as scattered letters. Entries are in match-class order.
        let direct_here = |section: &Section| {
            section
                .entries
                .first()
                .is_some_and(|(class, _)| *class <= direct)
        };
        if section.kind == FolderOutlineSectionKind::Elsewhere
            && direct_here(section)
            && !sections
                .iter()
                .any(|other| other.kind == FolderOutlineSectionKind::Matches && direct_here(other))
        {
            initial = Some(first);
        }
        let (id, name) = section.group.clone().unzip();
        described.push(FolderOutlineSection {
            kind: section.kind,
            id,
            name,
            offset: start,
            count: section.entries.len() as u64,
            eligible: section.eligible,
            folded: section.folded,
        });
    }
    Outline {
        total: at,
        initial,
        sections: described,
        page,
    }
}
