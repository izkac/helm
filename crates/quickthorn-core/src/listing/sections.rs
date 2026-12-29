//! Group only entry IDs. The backing view stays in newest-first order so
//! enumeration, watch patches and filters use their usual merge paths.
use super::{extension_of, Columns, EntryId, ListingTable};
use crate::workspace::timeline::{classify, Bounds};
use quickthorn_api::{FolderSection, FolderSections, GroupBy, TimelineGroup};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

// A folder may have a different suffix for every file. Bound both the
// metadata carried on each window and the number of buckets allocated.
const MAX_EXTENSIONS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SectionOrder {
    Timeline(Option<Bounds>),
    Grouped(GroupBy),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sections {
    order: SectionOrder,
    pub(super) folded: HashSet<String>,
    projection: OnceLock<Projection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Projection {
    visible: Vec<EntryId>,
    summary: FolderSections,
}

impl ListingTable {
    pub(crate) fn set_sections(&mut self, mode: Option<SectionOrder>) -> bool {
        if self.sections.as_ref().map(|s| s.order) == mode {
            return false;
        }
        let reorder = self.sections.is_some() != mode.is_some();
        self.sections = mode.map(|order| {
            Box::new(Sections {
                order,
                folded: HashSet::new(),
                projection: OnceLock::new(),
            })
        });
        if reorder {
            self.rebuild_view();
        }
        true
    }

    pub(crate) fn calendar(&mut self, bounds: Option<Bounds>) -> bool {
        let Some(state) = self.sections.as_mut() else {
            return false;
        };
        if !matches!(state.order, SectionOrder::Timeline(_)) {
            return false;
        }
        // A new day changes membership. Reopen the groups so the cursor
        // cannot silently move into a previously folded period.
        self.set_sections(Some(SectionOrder::Timeline(bounds)))
    }

    pub(crate) fn fold(&mut self, group: Option<&str>, collapsed: bool) -> bool {
        self.flush_pending_view();
        let Some(summary) = self.section_summary() else {
            return false;
        };
        let Some(state) = self.sections.as_mut() else {
            return false;
        };
        let mut changed = false;
        if group.is_none() && !collapsed {
            changed = !state.folded.is_empty();
            state.folded.clear();
        } else {
            for section in summary.groups {
                if group.is_none_or(|label| label == section.label) {
                    changed |= if collapsed {
                        state.folded.insert(section.label)
                    } else {
                        state.folded.remove(&section.label)
                    };
                }
            }
        }
        if changed {
            state.projection.take();
        }
        changed
    }

    pub(super) fn invalidate_sections(&mut self) {
        if let Some(state) = &mut self.sections {
            state.projection.take();
        }
    }

    fn projection(&self) -> Option<&Projection> {
        let state = self.sections.as_ref()?;
        Some(state.projection.get_or_init(|| {
            state.build(
                &self.columns,
                self.filtered.as_deref().unwrap_or(&self.view),
            )
        }))
    }

    pub(super) fn section_summary(&self) -> Option<Box<FolderSections>> {
        self.projection().map(|p| Box::new(p.summary.clone()))
    }

    pub(super) fn section_ids(&self) -> Option<&[EntryId]> {
        self.projection().map(|p| p.visible.as_slice())
    }
}

impl Sections {
    fn build(&self, columns: &Columns, ids: &[EntryId]) -> Projection {
        let mut buckets = BTreeMap::<(u8, &str), (Vec<EntryId>, u64)>::new();
        let mut extension_count = 0;
        for &id in ids {
            let i = id.index();
            let dir = columns.flags[i].is_dir();
            let size = columns.sizes[i];
            let key = if dir {
                (0, "Folders")
            } else {
                match &self.order {
                    SectionOrder::Timeline(bounds) => {
                        period(classify(bounds.as_ref(), columns.mtimes[i]))
                    }
                    SectionOrder::Grouped(GroupBy::Size) => match size {
                        0..=102399 => (1, "Under 100 KB"),
                        102400..=1048575 => (2, "100 KB to 1 MB"),
                        _ => (3, "1 MB and larger"),
                    },
                    SectionOrder::Grouped(by) => {
                        let name = columns.casefolded_name(i);
                        let suffix = extension_of(name.as_bytes());
                        let ext = &name[name.len() - suffix.len()..];
                        if *by == GroupBy::FileType {
                            let kind = file_type(ext);
                            (if kind == "Other files" { 2 } else { 1 }, kind)
                        } else if ext.is_empty() {
                            (2, "No extension")
                        } else if ext.len() > 128
                            || (extension_count >= MAX_EXTENSIONS
                                && !buckets.contains_key(&(1, ext)))
                        {
                            (3, "Other extensions")
                        } else {
                            if !buckets.contains_key(&(1, ext)) {
                                extension_count += 1;
                            }
                            (1, ext)
                        }
                    }
                }
            };
            let (members, bytes) = buckets.entry(key).or_default();
            members.push(id);
            if !dir {
                *bytes = bytes.saturating_add(size);
            }
        }
        let mut visible = Vec::with_capacity(ids.len());
        let mut groups = Vec::with_capacity(buckets.len());
        for ((rank, key), (mut members, bytes)) in buckets {
            let label = if self.order == SectionOrder::Grouped(GroupBy::Extension) && rank == 1 {
                format!(".{key}")
            } else {
                key.to_owned()
            };
            let collapsed = self.folded.contains(&label);
            groups.push(FolderSection {
                label,
                count: members.len() as u64,
                bytes,
                collapsed,
            });
            if !collapsed {
                visible.append(&mut members);
            }
        }
        Projection {
            visible,
            summary: FolderSections {
                by: match self.order {
                    SectionOrder::Grouped(by) => Some(by),
                    SectionOrder::Timeline(_) => None,
                },
                groups,
            },
        }
    }
}

fn period(group: TimelineGroup) -> (u8, &'static str) {
    use TimelineGroup::*;
    match group {
        Parent | Folders => (0, "Folders"),
        Future => (1, "Future"),
        Today => (2, "Today"),
        Yesterday => (3, "Yesterday"),
        ThisWeek => (4, "This week"),
        LastWeek => (5, "Last week"),
        ThisMonth => (6, "This month"),
        LastMonth => (7, "Last month"),
        Older => (8, "Older"),
        Unknown => (9, "Unknown date"),
    }
}

fn file_type(ext: &str) -> &'static str {
    match ext {
        "pdf" => "PDF documents",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" | "bmp" | "ico" | "tiff"
        | "tif" | "heic" | "heif" | "raw" | "psd" | "ai" | "dng" | "cr2" | "jxl" => "Images",
        "zip" | "gz" | "bz2" | "xz" | "tar" | "7z" | "rar" | "zst" | "cab" | "iso" | "dmg"
        | "tgz" | "lz" | "lzh" | "jar" => "Archives",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "opus" | "wma" | "mid" | "aiff" => "Audio",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "flv" | "mpeg" | "mpg" | "m4v" => "Videos",
        "txt" | "md" | "markdown" | "log" | "rst" | "rtf" | "tex" => "Text files",
        "doc" | "docx" | "docm" | "odt" | "pages" | "epub" => "Documents",
        "csv" | "tsv" | "xls" | "xlsx" | "xlsm" | "ods" | "numbers" => "Spreadsheets",
        "db" | "sqlite" | "sqlite3" | "mdb" | "accdb" | "dbf" => "Databases",
        "exe" | "msi" | "com" | "app" | "desktop" | "lnk" | "scr" | "apk" | "dll" | "bin" => {
            "Applications"
        }
        "ttf" | "otf" | "woff" | "woff2" | "eot" => "Fonts",
        "ppt" | "pptx" | "pptm" | "odp" | "key" => "Presentations",
        "rs" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "json" | "toml" | "yaml" | "yml"
        | "xml" | "html" | "css" | "scss" | "py" | "sh" | "bash" | "c" | "h" | "cpp" | "hpp"
        | "go" | "java" | "rb" | "php" | "sql" | "cs" | "pas" | "swift" | "kt" | "vue"
        | "svelte" | "lua" | "ps1" | "bat" | "cmd" | "ini" | "conf" => "Source code",
        _ => "Other files",
    }
}
