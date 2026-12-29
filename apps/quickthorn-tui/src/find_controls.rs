//! Editable criteria and page state. Matching, calendars and persistence stay in core.
use quickthorn_api::{
    ApiError, ApiErrorKind, FindAgeUnit, FindContentMode, FindCriteriaDraft, FindCriteriaProblem,
    FindExtensionGroupTable, FindHidden, FindIndexMode, FindIndexProbe, FindIndexSetting,
    FindModified, FindNameMode, FindNameTarget, FindPreview, FindQueryTarget, FindRoot, FindScope,
    FindSkippedPage, RecentSearchList, SavedSearchInfo, SavedSearchRootState,
};

use crate::search::SearchDrafts;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FindPage {
    #[default]
    Basic,
    Advanced,
    Saved,
    Recent,
    Preview,
    Skips,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CriteriaField {
    Scope,
    NameMode,
    NameTarget,
    NameCase,
    ContentMode,
    ContentCase,
    WholeWord,
    Kind,
    SizeMin,
    SizeMax,
    ModifiedMode,
    Age,
    AgeUnit,
    From,
    To,
    Timezone,
    Hidden,
    Depth,
    SearchArchives,
    SkipGitIgnored,
    ArchiveDepth,
    ExcludeFiles,
    ExcludeFolders,
    Extension(usize),
    Root(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreviewRequest {
    pub session: u64,
    pub hit: u64,
    pub path: String,
    pub generation: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct FindControls {
    pub page: FindPage,
    pub field: usize,
    pub horizontal: usize,
    pub criteria: FindCriteriaDraft,
    pub index_default: FindIndexSetting,
    pub index_probe: Option<FindIndexProbe>,
    pub initial_root: String,
    pub scope_chosen: bool,
    pub size_min: String,
    pub size_max: String,
    pub depth: String,
    pub archive_depth: String,
    pub age: String,
    pub age_unit: FindAgeUnit,
    pub modified_mode: usize,
    pub from: String,
    pub to: String,
    pub timezone: String,
    pub exclude_files: String,
    pub exclude_folders: String,
    pub groups: Option<FindExtensionGroupTable>,
    pub saved: Vec<SavedSearchInfo>,
    pub recent: Option<RecentSearchList>,
    pub saved_name: String,
    pub preset_row: usize,
    pub preset_name_focus: bool,
    pub root_states: Vec<SavedSearchRootState>,
    pub error: Option<ApiError>,
    pub notice: String,
    pub preview_request: Option<PreviewRequest>,
    pub preview: Option<FindPreview>,
    pub preview_generation: u64,
    pub detail_scroll: usize,
    pub skipped: Option<FindSkippedPage>,
    pub skipped_offset: u64,
    pub detail_rows: u32,
    pub observed_status: Option<quickthorn_api::FindStatus>,
    pub alias_roots: Vec<quickthorn_api::FolderSearchWindow>,
}

impl Default for FindControls {
    fn default() -> Self {
        Self {
            page: FindPage::Basic,
            field: 0,
            horizontal: 0,
            criteria: FindCriteriaDraft {
                skip_git_ignored: false,
                index: None,
                scope: FindScope::CurrentPane,
                roots: Vec::new(),
                name: String::new(),
                name_mode: FindNameMode::Text,
                name_target: FindNameTarget::Name,
                name_match_case: false,
                content: None,
                content_mode: FindContentMode::Contains,
                content_match_case: false,
                content_whole_word: false,
                target: FindQueryTarget::All,
                extension_groups: Vec::new(),
                size_min: None,
                size_max: None,
                modified: None,
                hidden: FindHidden::Include,
                max_depth: None,
                exclude_files: Vec::new(),
                exclude_folders: Vec::new(),
                search_archives: false,
                max_archive_depth: quickthorn_api::FIND_ARCHIVE_DEPTH_DEFAULT,
            },
            index_default: FindIndexSetting::default(),
            index_probe: None,
            initial_root: String::new(),
            scope_chosen: false,
            size_min: String::new(),
            size_max: String::new(),
            depth: String::new(),
            archive_depth: String::new(),
            age: "1".into(),
            age_unit: FindAgeUnit::Days,
            modified_mode: 0,
            from: String::new(),
            to: String::new(),
            timezone: "local".into(),
            exclude_files: String::new(),
            exclude_folders: String::new(),
            groups: None,
            saved: Vec::new(),
            recent: None,
            saved_name: String::new(),
            preset_row: 0,
            preset_name_focus: true,
            root_states: Vec::new(),
            error: None,
            notice: String::new(),
            preview_request: None,
            preview: None,
            preview_generation: 0,
            detail_scroll: 0,
            skipped: None,
            skipped_offset: 0,
            detail_rows: 0,
            observed_status: None,
            alias_roots: Vec::new(),
        }
    }
}

impl FindControls {
    pub fn index_mode(&self) -> FindIndexMode {
        self.criteria.index.unwrap_or(match self.index_default {
            FindIndexSetting::Off => FindIndexMode::Off,
            FindIndexSetting::Auto => FindIndexMode::Auto,
        })
    }

    pub fn cycle_index_mode(&mut self, backward: bool) {
        use FindIndexMode::*;
        self.criteria.index = Some(match (self.index_mode(), backward) {
            (Off, false) | (Require, true) => Auto,
            (Auto, false) | (Off, true) => Require,
            (Require, false) | (Auto, true) => Off,
        });
        if self
            .error
            .as_ref()
            .is_some_and(|error| matches!(error.kind, ApiErrorKind::IndexUnavailable { .. }))
        {
            self.error = None;
        }
    }

    pub fn draft_option_count(&self) -> usize {
        let c = &self.criteria;
        [
            c.scope != FindScope::CurrentPane,
            c.name_mode != FindNameMode::Text,
            c.name_target != FindNameTarget::Name,
            c.name_match_case,
            c.content_mode != FindContentMode::Contains,
            c.content_match_case,
            c.content_whole_word,
            c.target != FindQueryTarget::All,
            c.hidden != FindHidden::Include,
            !self.size_min.is_empty(),
            !self.size_max.is_empty(),
            !self.depth.is_empty(),
            c.search_archives,
            c.skip_git_ignored,
            !self.archive_depth.is_empty(),
            self.modified_mode != 0,
            !self.exclude_files.is_empty(),
            !self.exclude_folders.is_empty(),
        ]
        .into_iter()
        .filter(|enabled| *enabled)
        .count()
            + c.extension_groups.len()
    }

    pub fn fields(&self) -> Vec<CriteriaField> {
        use CriteriaField::*;
        let mut fields = vec![
            Scope,
            NameMode,
            NameTarget,
            NameCase,
            ContentMode,
            ContentCase,
            WholeWord,
            Kind,
            SizeMin,
            SizeMax,
            ModifiedMode,
            Age,
            AgeUnit,
            From,
            To,
            Timezone,
            Hidden,
            Depth,
            SearchArchives,
            ArchiveDepth,
            SkipGitIgnored,
            ExcludeFiles,
            ExcludeFolders,
        ];
        if let Some(groups) = &self.groups {
            fields.extend((0..groups.groups.len()).map(Extension));
        }
        fields.extend((0..self.criteria.roots.len()).map(Root));
        fields
    }

    pub fn selected_field(&self) -> CriteriaField {
        let fields = self.fields();
        fields[self.field.min(fields.len() - 1)]
    }

    pub fn text_mut(&mut self, field: CriteriaField) -> Option<&mut String> {
        use CriteriaField::*;
        match field {
            SizeMin => Some(&mut self.size_min),
            SizeMax => Some(&mut self.size_max),
            Depth => Some(&mut self.depth),
            ArchiveDepth => Some(&mut self.archive_depth),
            Age => Some(&mut self.age),
            From => Some(&mut self.from),
            To => Some(&mut self.to),
            Timezone => Some(&mut self.timezone),
            ExcludeFiles => Some(&mut self.exclude_files),
            ExcludeFolders => Some(&mut self.exclude_folders),
            Root(i) => self.criteria.roots.get_mut(i).map(|root| &mut root.path),
            _ => None,
        }
    }

    pub fn cycle(&mut self, field: CriteriaField, backwards: bool) {
        macro_rules! cycle {
            ($value:expr, [$($choice:expr),+]) => {{
                let choices = [$($choice),+];
                let index = choices.iter().position(|choice| *choice == $value).unwrap_or(0);
                $value = choices[(index + if backwards { choices.len() - 1 } else { 1 }) % choices.len()];
            }};
        }
        use CriteriaField::*;
        let c = &mut self.criteria;
        match field {
            Scope => {
                cycle!(
                    c.scope,
                    [
                        FindScope::CurrentPane,
                        FindScope::BothPanes,
                        FindScope::SelectedFolders,
                        FindScope::Custom
                    ]
                );
                self.scope_chosen = true;
            }
            NameMode => cycle!(
                c.name_mode,
                [
                    FindNameMode::Text,
                    FindNameMode::Wildcard,
                    FindNameMode::Exact,
                    FindNameMode::Regex
                ]
            ),
            NameTarget => cycle!(
                c.name_target,
                [FindNameTarget::Name, FindNameTarget::RelativePath]
            ),
            NameCase => c.name_match_case = !c.name_match_case,
            ContentMode => cycle!(
                c.content_mode,
                [
                    FindContentMode::Contains,
                    FindContentMode::NotContains,
                    FindContentMode::Regex
                ]
            ),
            ContentCase => c.content_match_case = !c.content_match_case,
            WholeWord => c.content_whole_word = !c.content_whole_word,
            Kind => cycle!(
                c.target,
                [
                    FindQueryTarget::All,
                    FindQueryTarget::Files,
                    FindQueryTarget::Dirs
                ]
            ),
            Hidden => cycle!(c.hidden, [FindHidden::Include, FindHidden::Exclude]),
            SearchArchives => c.search_archives = !c.search_archives,
            SkipGitIgnored => c.skip_git_ignored = !c.skip_git_ignored,
            ModifiedMode => {
                self.modified_mode = (self.modified_mode + if backwards { 3 } else { 1 }) % 4
            }
            AgeUnit => cycle!(
                self.age_unit,
                [
                    FindAgeUnit::Hours,
                    FindAgeUnit::Days,
                    FindAgeUnit::Weeks,
                    FindAgeUnit::Months,
                    FindAgeUnit::Years
                ]
            ),
            Extension(i) => {
                if let Some(group) = self.groups.as_ref().and_then(|table| table.groups.get(i)) {
                    if c.extension_groups.contains(&group.id) {
                        c.extension_groups.retain(|id| id != &group.id);
                    } else {
                        c.extension_groups.push(group.id.clone());
                    }
                }
            }
            _ => {}
        }
    }

    pub fn field_line(&self, field: CriteriaField) -> String {
        use CriteriaField::*;
        let c = &self.criteria;
        match field {
            Scope => format!("Scope: {:?}", c.scope),
            NameMode => format!("Name mode: {:?}", c.name_mode),
            NameTarget => format!("Name target: {:?}", c.name_target),
            NameCase => format!("Name case sensitive: {}", c.name_match_case),
            ContentMode => format!("Content mode: {:?}", c.content_mode),
            ContentCase => format!("Content case sensitive: {}", c.content_match_case),
            WholeWord => format!("Content whole word: {}", c.content_whole_word),
            Kind => format!("Kind: {:?}", c.target),
            SizeMin => format!("Minimum bytes (inclusive): {}", self.size_min),
            SizeMax => format!("Maximum bytes (inclusive): {}", self.size_max),
            ModifiedMode => format!(
                "Modified: {}",
                ["Any", "Within", "Older than", "Calendar range"][self.modified_mode]
            ),
            Age => format!("Age amount: {}", self.age),
            AgeUnit => format!("Age unit: {:?}", self.age_unit),
            From => format!("From day YYYY-MM-DD: {}", self.from),
            To => format!("Through day YYYY-MM-DD: {}", self.to),
            Timezone => format!("Timezone (local or machine zone): {}", self.timezone),
            Hidden => format!("Hidden entries: {:?}", c.hidden),
            Depth => format!("Maximum depth (empty unlimited, 0 root): {}", self.depth),
            SearchArchives => format!("Search archives: {}", c.search_archives),
            SkipGitIgnored => format!("Skip Git-ignored entries: {}", c.skip_git_ignored),
            ArchiveDepth => format!(
                "Max archive depth (1..=8, empty default 2): {}",
                self.archive_depth
            ),
            ExcludeFiles => format!("Exclude files (; wildcards): {}", self.exclude_files),
            ExcludeFolders => format!("Exclude folders (; wildcards): {}", self.exclude_folders),
            Extension(i) => self
                .groups
                .as_ref()
                .and_then(|table| table.groups.get(i))
                .map_or_else(String::new, |group| {
                    format!(
                        "[{}] {} ({}) [{}]",
                        if c.extension_groups.contains(&group.id) {
                            "x"
                        } else {
                            " "
                        },
                        group.label,
                        group.extensions.join(";"),
                        group.id
                    )
                }),
            Root(i) => {
                let root = &c.roots[i];
                format!(
                    "Root {}: {}  remote={:?}  {:?}",
                    i + 1,
                    self.alias_roots
                        .get(i)
                        .and_then(|w| super::app::alias_observation_text(w.entry.as_ref()))
                        .unwrap_or_else(|| root.path.clone()),
                    root.remote,
                    self.root_states.get(i)
                )
            }
        }
    }

    pub fn submitted(&self, drafts: &SearchDrafts) -> Result<FindCriteriaDraft, ApiError> {
        let mut c = self.criteria.clone();
        if c.scope == FindScope::CurrentPane
            && !self.scope_chosen
            && drafts.root != self.initial_root
        {
            c.scope = FindScope::Custom;
        }
        c.name.clone_from(&drafts.name);
        c.content = (!drafts.content.is_empty()).then(|| drafts.content.clone());
        if c.scope == FindScope::Custom {
            if c.roots.is_empty() {
                c.roots.push(FindRoot {
                    path: drafts.root.clone(),
                    remote: None,
                });
            } else {
                c.roots[0].path.clone_from(&drafts.root);
            }
        } else {
            c.roots.clear();
        }
        c.size_min = unsigned(&self.size_min, "size_min")?;
        c.size_max = unsigned(&self.size_max, "size_max")?;
        c.max_depth = unsigned(&self.depth, "max_depth")?;
        c.max_archive_depth = unsigned(&self.archive_depth, "max_archive_depth")?
            .unwrap_or(quickthorn_api::FIND_ARCHIVE_DEPTH_DEFAULT);
        c.modified = match self.modified_mode {
            1 | 2 => {
                let amount = unsigned(&self.age, "modified.amount")?
                    .ok_or_else(|| invalid("modified.amount"))?;
                Some(if self.modified_mode == 1 {
                    FindModified::Within {
                        amount,
                        unit: self.age_unit,
                    }
                } else {
                    FindModified::OlderThan {
                        amount,
                        unit: self.age_unit,
                    }
                })
            }
            3 => Some(FindModified::Range {
                from: (!self.from.is_empty()).then(|| self.from.clone()),
                to: (!self.to.is_empty()).then(|| self.to.clone()),
                timezone: self.timezone.clone(),
            }),
            _ => None,
        };
        c.exclude_files = patterns(&self.exclude_files);
        c.exclude_folders = patterns(&self.exclude_folders);
        Ok(c)
    }

    pub fn load(
        &mut self,
        criteria: FindCriteriaDraft,
        roots: Vec<SavedSearchRootState>,
        drafts: &mut SearchDrafts,
    ) {
        drafts.name.clone_from(&criteria.name);
        drafts.content = criteria.content.clone().unwrap_or_default();
        if let Some(root) = criteria.roots.first() {
            drafts.root.clone_from(&root.path);
        }
        self.size_min = criteria.size_min.map(|n| n.to_string()).unwrap_or_default();
        self.size_max = criteria.size_max.map(|n| n.to_string()).unwrap_or_default();
        self.depth = criteria
            .max_depth
            .map(|n| n.to_string())
            .unwrap_or_default();
        self.archive_depth =
            if criteria.max_archive_depth != quickthorn_api::FIND_ARCHIVE_DEPTH_DEFAULT {
                criteria.max_archive_depth.to_string()
            } else {
                String::new()
            };
        self.modified_mode = 0;
        match &criteria.modified {
            Some(FindModified::Within { amount, unit })
            | Some(FindModified::OlderThan { amount, unit }) => {
                self.modified_mode =
                    if matches!(&criteria.modified, Some(FindModified::Within { .. })) {
                        1
                    } else {
                        2
                    };
                self.age = amount.to_string();
                self.age_unit = *unit;
            }
            Some(FindModified::Range { from, to, timezone }) => {
                self.modified_mode = 3;
                self.from = from.clone().unwrap_or_default();
                self.to = to.clone().unwrap_or_default();
                self.timezone.clone_from(timezone);
            }
            None => {}
        }
        self.exclude_files = criteria.exclude_files.join(";");
        self.exclude_folders = criteria.exclude_folders.join(";");
        self.criteria = criteria;
        self.root_states = roots;
        self.error = None;
        self.scope_chosen = true;
        self.notice = "Loaded draft; Enter in Basic/Advanced explicitly starts".into();
    }

    pub fn reveal_error(&mut self, error: ApiError) {
        if let ApiErrorKind::InvalidFindCriteria { field, .. } = &error.kind {
            let fields = self.fields();
            let owning = match field.as_str() {
                "scope" | "roots" => CriteriaField::Scope,
                "name_mode" | "name" => CriteriaField::NameMode,
                "name_target" => CriteriaField::NameTarget,
                "name_match_case" => CriteriaField::NameCase,
                "content_mode" | "content" => CriteriaField::ContentMode,
                "content_match_case" => CriteriaField::ContentCase,
                "content_whole_word" => CriteriaField::WholeWord,
                "target" => CriteriaField::Kind,
                "size_min" => CriteriaField::SizeMin,
                "size_max" => CriteriaField::SizeMax,
                "max_depth" => CriteriaField::Depth,
                "search_archives" => CriteriaField::SearchArchives,
                "skip_git_ignored" => CriteriaField::SkipGitIgnored,
                "max_archive_depth" => CriteriaField::ArchiveDepth,
                "hidden" => CriteriaField::Hidden,
                "modified.amount" => CriteriaField::Age,
                "modified.unit" => CriteriaField::AgeUnit,
                "modified.from" => CriteriaField::From,
                "modified.to" => CriteriaField::To,
                "modified.timezone" => CriteriaField::Timezone,
                s if s.starts_with("exclude_files") => CriteriaField::ExcludeFiles,
                s if s.starts_with("exclude_folders") => CriteriaField::ExcludeFolders,
                s if s.starts_with("extension_groups") => CriteriaField::Extension(0),
                s if s.starts_with("roots[") => CriteriaField::Root(
                    s.split(['[', ']'])
                        .nth(1)
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0),
                ),
                _ => CriteriaField::ModifiedMode,
            };
            self.page = FindPage::Advanced;
            self.field = fields.iter().position(|f| *f == owning).unwrap_or(0);
        }
        self.error = Some(error);
    }
}

fn patterns(text: &str) -> Vec<String> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split(';').map(str::to_owned).collect()
    }
}

fn unsigned<T: std::str::FromStr>(text: &str, field: &str) -> Result<Option<T>, ApiError> {
    if text.is_empty() {
        Ok(None)
    } else if text.bytes().all(|b| b.is_ascii_digit()) {
        text.parse().map(Some).map_err(|_| invalid(field))
    } else {
        Err(invalid(field))
    }
}

fn invalid(field: &str) -> ApiError {
    ApiError {
        kind: ApiErrorKind::InvalidFindCriteria {
            field: field.into(),
            problem: FindCriteriaProblem::InvalidValue,
        },
        target: Some(field.into()),
        reason: format!("{field}: enter unsigned decimal digits"),
        action: Some("Edit this field and retry".into()),
    }
}
