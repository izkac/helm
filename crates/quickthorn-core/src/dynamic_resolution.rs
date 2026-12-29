//! Prepared resolution. The task 4.4 runtime owner must create
//! one request off-lock and retain it across both sides of a pair. Construction
//! only clones lazy handles; no input is read until an explicit resolve.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use quickthorn_api::{
    DynamicResolutionFacts, DynamicTargetClass, DynamicTargetError as Error, FavoriteTarget,
    FolderSearchSource, InvalidResolvedPathCause as Cause, KnownFolder, NewestResolutionFact,
    ResolvedFolderDestination, UnsupportedLocationCause,
};
use quickthorn_platform::environment::EnvironmentName;
use quickthorn_vfs::{
    FileType, ListOptions, MountedProvider, ProviderKind, VPath, VfsError, VfsName, VfsProvider,
};

use crate::explicit_paths::{
    native_byte_len, parse_explicit_native_path, validate_native_fragment,
};
use crate::{
    favorite_local_path, favorite_local_target, favorite_target_display, CoreError, EnvLookup,
    KnownFolders, LocalCalendar, LocalDate, NativeKnownFolder, ParsedTemplate, TemplatePartKind,
    TemplateScope, TemplateToken,
};

const MAX_ENV_BYTES: usize = 32767;
const MAX_PATH_BYTES: usize = 32768;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoIoResolution {
    pub destination: ResolvedFolderDestination,
    pub facts: DynamicResolutionFacts,
    literal_or_date: Vec<bool>,
    base: Option<FavoriteTarget>,
    newest: bool,
}

/// Request-scoped native values, including failed lookups. Never cache this
/// object across invocations; take the services from Workspace's lazy handles.
pub struct DynamicResolutionRequest {
    environment: Arc<dyn EnvLookup>,
    folders: Arc<dyn KnownFolders>,
    calendar: Arc<dyn LocalCalendar>,
    date: Option<Result<LocalDate, Error>>,
    variables: BTreeMap<EnvironmentName, Result<OsString, Error>>,
    known_folders: Vec<(NativeKnownFolder, Result<OsString, Error>)>,
    progress: Option<Arc<ResolutionProgress>>,
    cancel: Option<Arc<AtomicBool>>,
}

fn invalid(cause: Cause, token: Option<String>) -> Error {
    Error::InvalidResolvedPath { cause, token }
}

impl NoIoResolution {
    /// Activation-only destination check and bounded missing planning. Preview
    /// and pick resolution never call this method.
    fn check_destination(
        &self,
        mounts: &MountedProvider,
        cancel: &AtomicBool,
        progress: Option<&ResolutionProgress>,
    ) -> crate::Result<()> {
        if !matches!(self.destination.target, FavoriteTarget::Local { .. }) {
            return Ok(());
        }
        check_cancel(cancel)?;
        let path = favorite_local_path(&self.destination.target)?;
        let (provider, relative) = local_route(mounts, &path)?;
        if let Some(progress) = progress {
            progress.begin(&path, provider.kind());
        }
        let result = provider.metadata(&relative);
        if let Some(progress) = progress {
            progress.mark();
        }
        match result {
            Ok(m) if m.is_dir() => Ok(()),
            Ok(_) => Err(VfsError::NotADirectory {
                path: path.display(),
            }
            .into()),
            Err(VfsError::NotFound { .. }) => {
                let plan = self.missing_plan(mounts, cancel, progress)?;
                Err(dynamic(Error::MissingFolder {
                    plan: Box::new(plan),
                }))
            }
            Err(e) => Err(e.into()),
        }
    }

    fn missing_plan(
        &self,
        mounts: &MountedProvider,
        cancel: &AtomicBool,
        progress: Option<&ResolutionProgress>,
    ) -> crate::Result<quickthorn_api::MissingFolderPlan> {
        use quickthorn_api::{MissingFolderBlockedBy as Block, MissingFolderPlan};
        let mut plan = MissingFolderPlan {
            resolved: self.destination.clone(),
            existing_ancestor: None,
            missing: Vec::new(),
            base: self.base.clone(),
            creatable: false,
            blocked_by: None,
        };
        let FavoriteTarget::Local { segments } = &self.destination.target else {
            plan.blocked_by = Some(Block::Remote);
            return Ok(plan);
        };
        let full = favorite_local_path(&self.destination.target)?;
        for depth in 1..=8.min(segments.len()) {
            check_cancel(cancel)?;
            let n = segments.len() - depth;
            let ancestor = VPath::from_segments(full.segments()[..n].to_vec());
            let (provider, relative) = local_route(mounts, &ancestor)?;
            if let Some(progress) = progress {
                progress.begin(&ancestor, provider.kind());
            }
            let result = provider.metadata(&relative);
            if let Some(progress) = progress {
                progress.mark();
            }
            match result {
                Ok(m) if m.is_dir() => {
                    plan.existing_ancestor = Some(favorite_local_target(&ancestor));
                    plan.missing = segments[n..].to_vec();
                    let base_len = match &self.base {
                        Some(FavoriteTarget::Local { segments }) => segments.len(),
                        _ => 0,
                    };
                    plan.blocked_by = if self.newest {
                        Some(Block::Newest)
                    } else if n < base_len {
                        Some(Block::MissingBase)
                    } else if self.literal_or_date.len() != segments.len()
                        || self.literal_or_date[n..].iter().any(|v| !v)
                    {
                        Some(Block::NonLiteralOrDate)
                    } else {
                        None
                    };
                    plan.creatable = plan.blocked_by.is_none();
                    return Ok(plan);
                }
                Ok(_) => {
                    return Err(VfsError::NotADirectory {
                        path: ancestor.display(),
                    }
                    .into())
                }
                Err(VfsError::NotFound { .. }) => {}
                Err(e) => return Err(e.into()),
            }
        }
        plan.blocked_by = Some(Block::ProbeLimit);
        // Keep the bounded ordered suffix, but never invent an ancestor.
        plan.missing = segments[segments.len().saturating_sub(8)..].to_vec();
        Ok(plan)
    }
}

impl DynamicResolutionRequest {
    pub(crate) fn check_destination(
        &self,
        value: &NoIoResolution,
        mounts: &MountedProvider,
        cancel: &AtomicBool,
    ) -> crate::Result<()> {
        value.check_destination(mounts, cancel, self.progress.as_deref())
    }

    pub(crate) fn begin_provider_work(&self, mounts: &MountedProvider, path: &VPath) {
        if let Some(progress) = &self.progress {
            if let Ok((provider, _)) = mounts.resolve(path) {
                progress.begin(path, provider.kind());
            }
        }
    }

    /// Explicit off-lock filesystem work; never called by cached search or picks.
    /// The owner passes Workspace's shared mount handle, retains the captured
    /// tab/route and routing revision, and revalidates them before publication.
    pub fn resolve_filesystem(
        &mut self,
        target: &FavoriteTarget,
        parsed: &ParsedTemplate,
        mounts: &MountedProvider,
        current_folder: Option<&FavoriteTarget>,
        cancel: &AtomicBool,
    ) -> Result<NoIoResolution, crate::CoreError> {
        check_cancel(cancel)?;
        self.validate(target, parsed).map_err(dynamic)?;
        if parsed.class() == DynamicTargetClass::NoIo {
            return self.resolve(target, parsed).map_err(dynamic);
        }
        // Freeze native inputs before any provider can block or cross midnight.
        // The same request retains these values for both sides of a pair.
        self.prepare_inputs(parsed).map_err(dynamic)?;
        let uses_repo = parsed
            .segments()
            .iter()
            .flat_map(|s| &s.parts)
            .any(|p| matches!(p.kind, TemplatePartKind::Token(TemplateToken::Repo)));
        let repository = if uses_repo {
            Some(resolve_repository(
                mounts,
                current_folder,
                cancel,
                self.progress.as_deref(),
            )?)
        } else {
            None
        };
        let pattern = parsed
            .segments()
            .last()
            .and_then(|s| s.parts.first())
            .and_then(|p| {
                if let TemplatePartKind::Token(TemplateToken::Newest(pattern)) = &p.kind {
                    Some(pattern.as_str())
                } else {
                    None
                }
            });
        let mut result = self
            .render(target, parsed, pattern.is_some(), repository.as_ref())
            .map_err(dynamic)?;
        check_cancel(cancel)?;
        let Some(pattern) = pattern else {
            return Ok(result);
        };
        let parent = favorite_local_path(&result.destination.target)?;
        let (provider, relative) = local_route(mounts, &parent)?;
        check_cancel(cancel)?;
        if let Some(progress) = &self.progress {
            progress.route(&parent, provider.kind());
        }
        let mut stream = provider.list(
            &relative,
            ListOptions {
                max_workers: Some(0),
                ..ListOptions::default()
            },
        )?;
        self.mark_progress();
        let mut matcher =
            crate::name_filter::NameMatcher::from_casefolded(&pattern.to_lowercase(), true);
        let mut best: Option<(i64, VfsName)> = None;
        let mut examined = 0;
        let mut skipped_missing_mtime = 0;
        loop {
            check_cancel(cancel)?;
            let Some(entry) = stream.next() else { break };
            check_cancel(cancel)?;
            self.mark_progress();
            let entry = entry?;
            examined += 1;
            if examined > 100_000 {
                return Err(dynamic(Error::TooManyEntries {
                    parent: result.destination.target,
                    limit: 100_000,
                    examined,
                }));
            }
            let Some(mtime) = entry.metadata.mtime else {
                // Count missing timestamps even on excluded files/hidden names.
                skipped_missing_mtime += 1;
                continue;
            };
            let display = entry.name.display();
            if !entry.metadata.is_dir()
                || (!pattern.starts_with('.')
                    && (display.starts_with('.') || entry.metadata.is_hidden))
                || !matcher.matches(&display.to_lowercase())
            {
                continue;
            }
            if best.as_ref().is_none_or(|(time, name)| {
                mtime > *time || (mtime == *time && compare_names(&entry.name, name).is_gt())
            }) {
                best = Some((mtime, entry.name));
            }
        }
        check_cancel(cancel)?;
        let Some((_, name)) = best else {
            return Err(dynamic(Error::NoMatch {
                parent: result.destination.target,
                pattern: pattern.into(),
            }));
        };
        let mut selected = parent;
        selected.push(name.clone());
        let concrete = favorite_local_target(&selected);
        // Validate the provider's exact native component and the complete bound.
        favorite_local_path(&concrete)?;
        let native = native_path(&selected).map_err(dynamic)?;
        if native_byte_len(&native) > MAX_PATH_BYTES {
            return Err(dynamic(invalid(
                Cause::TooLong,
                Some(format!("newest:{pattern}")),
            )));
        }
        parse_explicit_native_path(&native)
            .map_err(|cause| dynamic(invalid(cause, Some(format!("newest:{pattern}")))))?;
        let FavoriteTarget::Local { mut segments } =
            favorite_local_target(&VPath::from_segments(vec![name]))
        else {
            return Err(dynamic(invalid(Cause::UnsupportedForm, None)));
        };
        result.facts.newest = segments.pop().map(|name| NewestResolutionFact {
            name,
            examined,
            skipped_missing_mtime,
        });
        result.destination.path = favorite_target_display(&concrete).into();
        result.destination.target = concrete;
        result.literal_or_date.push(false);
        result.newest = true;
        Ok(result)
    }

    pub fn new(
        environment: Arc<dyn EnvLookup>,
        folders: Arc<dyn KnownFolders>,
        calendar: Arc<dyn LocalCalendar>,
    ) -> Self {
        Self {
            environment,
            folders,
            calendar,
            date: None,
            variables: BTreeMap::new(),
            known_folders: Vec::new(),
            progress: None,
            cancel: None,
        }
    }

    /// Resolve one native environment fact with this request's existing cache and
    /// value bounds. Import uses this when a native name exceeds template grammar.
    /// This does not parse a target, inspect a directory, or read the calendar.
    pub(crate) fn environment_value(&mut self, name: &str) -> Result<OsString, Error> {
        if name.is_empty() || name.contains(['\0', '=']) {
            return Err(invalid(Cause::InvalidComponent, None));
        }
        self.token_value(
            &TemplateToken::Env(name.into()),
            &Err(Error::LocalDateUnavailable),
            &mut DynamicResolutionFacts::default(),
        )
    }

    pub(crate) fn set_progress(&mut self, progress: Arc<ResolutionProgress>) {
        self.progress = Some(progress);
    }

    pub(crate) fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    fn check_runtime_cancel(&self) -> Result<(), Error> {
        if self
            .cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire))
        {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn mark_progress(&self) {
        if let Some(progress) = &self.progress {
            progress.mark();
        }
    }

    /// Warnings and resolution use the same cached actual lookup, including failures.
    pub(crate) fn draft_warnings(
        &mut self,
        parsed: &ParsedTemplate,
    ) -> Vec<quickthorn_api::DynamicDraftWarning> {
        let date = self.capture_date();
        let mut facts = DynamicResolutionFacts::default();
        let mut warnings = Vec::new();
        for part in parsed.segments().iter().flat_map(|s| &s.parts) {
            if let TemplatePartKind::Token(token @ TemplateToken::Env(_)) = &part.kind {
                if let Err(Error::UndefinedVariable { name }) =
                    self.token_value(token, &date, &mut facts)
                {
                    let warning = quickthorn_api::DynamicDraftWarning::UndefinedVariable { name };
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }
        }
        warnings
    }

    pub(crate) fn input_facts(&self, parsed: &ParsedTemplate) -> DynamicResolutionFacts {
        // The request cache can span several group entries. An observation
        // describes only this template's inputs which were actually attempted.
        let mut variables: Vec<String> = Vec::new();
        let mut known_folders = Vec::new();
        for part in parsed.segments().iter().flat_map(|s| &s.parts) {
            let TemplatePartKind::Token(token) = &part.kind else {
                continue;
            };
            if let TemplateToken::Env(name) = token {
                if self.variables.contains_key(&EnvironmentName::new(name))
                    && !variables
                        .iter()
                        .any(|key| quickthorn_platform::environment::names_equal(key, name))
                {
                    variables.push(name.clone());
                }
            }
            let folder = match token {
                TemplateToken::Home => Some((NativeKnownFolder::Home, KnownFolder::Home)),
                TemplateToken::Desktop => Some((NativeKnownFolder::Desktop, KnownFolder::Desktop)),
                TemplateToken::Documents => {
                    Some((NativeKnownFolder::Documents, KnownFolder::Documents))
                }
                TemplateToken::Downloads => {
                    Some((NativeKnownFolder::Downloads, KnownFolder::Downloads))
                }
                _ => None,
            };
            if let Some((native, wire)) = folder {
                if self.known_folders.iter().any(|(key, _)| *key == native)
                    && !known_folders.contains(&wire)
                {
                    known_folders.push(wire);
                }
            }
        }
        let uses_date = parsed.segments().iter().flat_map(|s| &s.parts).any(|p| {
            matches!(
                p.kind,
                TemplatePartKind::Token(
                    TemplateToken::Year
                        | TemplateToken::Month
                        | TemplateToken::Day
                        | TemplateToken::YearMonth
                        | TemplateToken::YearMonthDay
                )
            )
        });
        DynamicResolutionFacts {
            local_date: if uses_date {
                self.date
                    .as_ref()
                    .and_then(|d| d.as_ref().ok())
                    .map(|d| format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
            } else {
                None
            },
            variables,
            known_folders,
            ..Default::default()
        }
    }

    /// Consume the cached parsed target captured under the lock. Draft owners
    /// use the same parser first. Mismatched target/syntax fails closed.
    pub fn resolve(
        &mut self,
        target: &FavoriteTarget,
        parsed: &ParsedTemplate,
    ) -> Result<NoIoResolution, Error> {
        self.check_runtime_cancel()?;
        self.validate(target, parsed)?;
        if parsed.class() == DynamicTargetClass::FileSystem {
            return Err(Error::NeedsResolution {
                template: parsed.canonical_text().into(),
            });
        }
        self.render(target, parsed, false, None)
    }

    fn validate(&self, target: &FavoriteTarget, parsed: &ParsedTemplate) -> Result<(), Error> {
        let matches = match target {
            FavoriteTarget::Template { template } => {
                parsed.scope() == TemplateScope::Local && template == parsed.canonical_text()
            }
            FavoriteTarget::RemoteTemplate { template, .. } => {
                parsed.scope() == TemplateScope::Remote && template == parsed.canonical_text()
            }
            _ => false,
        };
        if !matches {
            return Err(invalid(Cause::UnsupportedForm, None));
        }
        Ok(())
    }

    fn capture_date(&mut self) -> Result<LocalDate, Error> {
        self.check_runtime_cancel()?;
        let first = self.date.is_none();
        let value = self
            .date
            .get_or_insert_with(|| {
                self.calendar
                    .snapshot()
                    .map_err(|_| Error::LocalDateUnavailable)
            })
            .clone();
        if first {
            self.mark_progress();
        }
        value
    }

    /// Freeze the parsed target's native inputs off-lock, without target I/O.
    /// A pair owner calls this for BOTH sides before performing either side;
    /// `resolve_filesystem` also calls it for standalone explicit resolutions.
    pub fn prepare_inputs(&mut self, parsed: &ParsedTemplate) -> Result<(), Error> {
        self.check_runtime_cancel()?;
        let date = self.capture_date();
        let mut facts = DynamicResolutionFacts::default();
        for part in parsed.segments().iter().flat_map(|s| &s.parts) {
            if let TemplatePartKind::Token(token) = &part.kind {
                if !matches!(token, TemplateToken::Repo | TemplateToken::Newest(_)) {
                    self.token_value(token, &date, &mut facts)?;
                }
            }
        }
        Ok(())
    }

    /// Pair activation freezes both inputs before either side can enter a provider.
    /// Even a failure on the first side must not defer the second snapshot until
    /// after a filesystem operation; both results use this request's native cache.
    pub fn prepare_pair_inputs(
        &mut self,
        left: &ParsedTemplate,
        right: &ParsedTemplate,
    ) -> Result<(), Error> {
        let left = self.prepare_inputs(left);
        let right = self.prepare_inputs(right);
        left.and(right)
    }

    fn render(
        &mut self,
        target: &FavoriteTarget,
        parsed: &ParsedTemplate,
        omit_newest: bool,
        repository: Option<&VPath>,
    ) -> Result<NoIoResolution, Error> {
        // Capture at the start, before platform/env work can cross midnight.
        // A calendar failure is relevant only when this target uses date tokens.
        let date = self.capture_date();
        let mut facts = DynamicResolutionFacts::default();
        let mut output = OsString::new();
        let mut last_token = None;
        let mut first_token = None;
        let mut literal_or_date = Vec::new();
        let mut base = None;
        let text = parsed.canonical_text();
        let separator = |ch| {
            ch == '/' || (parsed.scope() == TemplateScope::Local && cfg!(windows) && ch == '\\')
        };
        if let Some(first) = parsed.segments().first() {
            output.push(&text[..first.offset as usize]);
        } else {
            // The local root and the remote connection root have no parts.
            output.push(text);
        }
        let segments = if omit_newest {
            &parsed.segments()[..parsed.segments().len() - 1]
        } else {
            parsed.segments()
        };
        for (index, segment) in segments.iter().enumerate() {
            if index > 0 {
                let prefix = &text[..segment.offset as usize];
                output.push(&prefix[prefix.trim_end_matches(separator).len()..]);
            }
            let mut segment_value = OsString::new();
            let mut segment_token = None;
            for part in &segment.parts {
                let value = match &part.kind {
                    TemplatePartKind::Literal(value) => OsString::from(value),
                    TemplatePartKind::Token(token) => {
                        let name = token.canonical_name();
                        if part.offset == 0 {
                            first_token = Some(name.clone());
                        }
                        last_token = Some(name.clone());
                        segment_token = Some(name.clone());
                        let value = if *token == TemplateToken::Repo {
                            let root = repository.ok_or_else(|| Error::NeedsResolution {
                                template: parsed.canonical_text().into(),
                            })?;
                            facts.repository_root = Some(favorite_local_target(root));
                            native_path(root)?
                        } else {
                            self.token_value(token, &date, &mut facts)?
                        };
                        if parsed.scope() == TemplateScope::Local {
                            validate_native_fragment(
                                &value,
                                output.is_empty() && segment_value.is_empty(),
                            )
                            .map_err(|cause| invalid(cause, Some(name)))?;
                        }
                        value
                    }
                };
                segment_value.push(value);
                if native_byte_len(&output) + native_byte_len(&segment_value) > MAX_PATH_BYTES {
                    return Err(invalid(Cause::TooLong, last_token));
                }
            }
            if parsed.scope() == TemplateScope::Local {
                validate_native_fragment(&segment_value, output.is_empty())
                    .map_err(|cause| invalid(cause, segment_token))?;
            } else if segment_value
                .to_str()
                .is_none_or(|value| value.chars().any(char::is_control))
            {
                return Err(invalid(Cause::InvalidComponent, segment_token));
            }
            output.push(segment_value);
            if parsed.scope() == TemplateScope::Local {
                // Component counts come from the actual native prefix, including
                // separators supplied by an environment value. Never split display text.
                let mut prefix = output.clone();
                prefix.push("/");
                if let Ok(path) = parse_explicit_native_path(&prefix) {
                    let allowed = segment.parts.iter().all(|part| {
                        matches!(
                            &part.kind,
                            TemplatePartKind::Literal(_)
                                | TemplatePartKind::Token(
                                    TemplateToken::Year
                                        | TemplateToken::Month
                                        | TemplateToken::Day
                                        | TemplateToken::YearMonth
                                        | TemplateToken::YearMonthDay
                                )
                        )
                    });
                    literal_or_date.resize(path.segments().len(), allowed);
                    if index == 0 && !allowed {
                        base = Some(favorite_local_target(&path));
                    }
                }
            }
        }
        if !omit_newest && !parsed.segments().is_empty() {
            output.push(&text[text.trim_end_matches(separator).len()..]);
        }
        if native_byte_len(&output) > MAX_PATH_BYTES {
            return Err(invalid(Cause::TooLong, last_token));
        }
        let concrete = match target {
            FavoriteTarget::Template { .. } => {
                let path = parse_explicit_native_path(&output)
                    .map_err(|cause| invalid(cause, first_token))?;
                favorite_local_target(&path)
            }
            FavoriteTarget::RemoteTemplate { connection_id, .. } => {
                FavoriteTarget::SavedConnection {
                    connection_id: connection_id.clone(),
                    // Remote grammar admits only UTF-8 literals and date tokens.
                    relative_path: output
                        .into_string()
                        .map_err(|_| invalid(Cause::InvalidComponent, last_token))?,
                }
            }
            _ => return Err(invalid(Cause::UnsupportedForm, None)),
        };
        let path = favorite_target_display(&concrete).into();
        Ok(NoIoResolution {
            destination: ResolvedFolderDestination {
                project: None,
                alias: None,
                target: concrete,
                path,
                source: FolderSearchSource::Favorites,
            },
            facts,
            literal_or_date,
            base,
            newest: omit_newest,
        })
    }

    fn token_value(
        &mut self,
        token: &TemplateToken,
        date: &Result<LocalDate, Error>,
        facts: &mut DynamicResolutionFacts,
    ) -> Result<OsString, Error> {
        self.check_runtime_cancel()?;
        let folder = match token {
            TemplateToken::Home => Some((NativeKnownFolder::Home, KnownFolder::Home)),
            TemplateToken::Desktop => Some((NativeKnownFolder::Desktop, KnownFolder::Desktop)),
            TemplateToken::Documents => {
                Some((NativeKnownFolder::Documents, KnownFolder::Documents))
            }
            TemplateToken::Downloads => {
                Some((NativeKnownFolder::Downloads, KnownFolder::Downloads))
            }
            _ => None,
        };
        if let Some((native, wire)) = folder {
            if !facts.known_folders.contains(&wire) {
                facts.known_folders.push(wire);
            }
            if let Some((_, value)) = self.known_folders.iter().find(|(key, _)| *key == native) {
                return value.clone();
            }
            let value = self
                .folders
                .resolve(native)
                .map_err(|_| Error::UnavailableKnownFolder { folder: wire })
                .and_then(|path| {
                    validate_native_fragment(path.as_os_str(), true)
                        .map_err(|cause| invalid(cause, Some(native.token().into())))?;
                    parse_explicit_native_path(path.as_os_str())
                        .map_err(|cause| invalid(cause, Some(native.token().into())))?;
                    Ok(path.into_os_string())
                });
            self.mark_progress();
            self.known_folders.push((native, value.clone()));
            return value;
        }
        if let TemplateToken::Env(name) = token {
            if !facts
                .variables
                .iter()
                .any(|key| quickthorn_platform::environment::names_equal(key, name))
            {
                facts.variables.push(name.clone());
            }
            let key = EnvironmentName::new(name);
            if let Some(value) = self.variables.get(&key) {
                return value.clone();
            }
            let value = self
                .environment
                .var_os(name)
                .ok_or_else(|| Error::UndefinedVariable { name: name.clone() })
                .and_then(|value| {
                    if value.is_empty() {
                        Err(Error::EmptyVariable { name: name.clone() })
                    } else if native_byte_len(&value) > MAX_ENV_BYTES {
                        Err(Error::EnvironmentValueTooLong {
                            name: name.clone(),
                            max: MAX_ENV_BYTES as u64,
                        })
                    } else {
                        Ok(value)
                    }
                });
            self.mark_progress();
            self.variables.insert(key, value.clone());
            return value;
        }
        let date = date.clone()?;
        let year = format!("{:04}", date.year());
        let month = format!("{:02}", date.month());
        let day = format!("{:02}", date.day());
        facts.local_date = Some(format!("{year}-{month}-{day}"));
        let value = match token {
            TemplateToken::Year => year,
            TemplateToken::Month => month,
            TemplateToken::Day => day,
            TemplateToken::YearMonth => format!("{year}-{month}"),
            TemplateToken::YearMonthDay => format!("{year}-{month}-{day}"),
            _ => {
                return Err(Error::NeedsResolution {
                    template: token.canonical_name(),
                })
            }
        };
        Ok(value.into())
    }
}

fn dynamic(error: Error) -> CoreError {
    CoreError::DynamicTarget {
        error: Box::new(error),
    }
}

fn resolve_repository(
    mounts: &MountedProvider,
    current: Option<&FavoriteTarget>,
    cancel: &AtomicBool,
    progress: Option<&ResolutionProgress>,
) -> Result<VPath, CoreError> {
    let start = current.ok_or_else(|| dynamic(Error::NoCurrentFolder))?;
    if matches!(start, FavoriteTarget::SavedConnection { .. }) {
        return Err(dynamic(Error::UnsupportedLocation {
            cause: UnsupportedLocationCause::Remote,
        }));
    }
    let mut logical = favorite_local_path(start)?;
    let (provider, mut relative) = local_route(mounts, &logical)?;
    let native = native_path(&logical).map_err(dynamic)?;
    parse_explicit_native_path(&native)
        .map_err(|cause| dynamic(invalid(cause, Some("repo".into()))))?;
    // MountedProvider strips exactly the selected prefix. Keep this floor and pin
    // its provider Arc for the complete logical walk, including a root marker.
    let floor = logical.segments().len() - relative.segments().len();
    for _ in 0..64 {
        check_cancel(cancel)?;
        let mut marker = logical.clone();
        marker.push(".git".into());
        let (marker_provider, marker_relative) = local_route(mounts, &marker)?;
        if !Arc::ptr_eq(&provider, &marker_provider) {
            return Err(CoreError::FolderTargetStale);
        }
        let mut expected_marker = relative.clone();
        expected_marker.push(".git".into());
        if marker_relative != expected_marker {
            return Err(CoreError::FolderTargetStale);
        }
        if let Some(progress) = progress {
            progress.route(&logical, provider.kind());
        }
        let result = provider.metadata(&marker_relative);
        if let Some(progress) = progress {
            progress.mark();
        }
        check_cancel(cancel)?;
        match result {
            Ok(metadata) if matches!(metadata.file_type, FileType::Dir | FileType::File) => {
                return Ok(logical)
            }
            Ok(_) | Err(VfsError::NotFound { .. }) => {}
            Err(error) => return Err(error.into()),
        }
        if logical.segments().len() == floor {
            break;
        }
        logical = VPath::from_segments(logical.segments()[..logical.segments().len() - 1].to_vec());
        relative =
            VPath::from_segments(relative.segments()[..relative.segments().len() - 1].to_vec());
    }
    Err(dynamic(Error::NoRepository {
        start: start.clone(),
    }))
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), CoreError> {
    if cancel.load(Ordering::Acquire) {
        Err(dynamic(Error::Cancelled))
    } else {
        Ok(())
    }
}

fn local_route(
    mounts: &MountedProvider,
    logical: &VPath,
) -> Result<(Arc<dyn VfsProvider + Send + Sync>, VPath), CoreError> {
    let (provider, relative) = mounts.resolve(logical)?;
    let cause = match provider.kind() {
        ProviderKind::Local => return Ok((provider, relative)),
        ProviderKind::Sftp | ProviderKind::Ftp | ProviderKind::WebDav => {
            UnsupportedLocationCause::Remote
        }
        ProviderKind::Archive => UnsupportedLocationCause::Archive,
        _ => UnsupportedLocationCause::Virtual,
    };
    Err(dynamic(Error::UnsupportedLocation { cause }))
}

fn compare_names(left: &VfsName, right: &VfsName) -> std::cmp::Ordering {
    match (left.as_os_str().to_str(), right.as_os_str().to_str()) {
        // UTF-8 string ordering is Unicode code-point order, unlike Windows OsStr.
        (Some(left), Some(right)) => left.cmp(right),
        // Follow the listing's native total order for non-Unicode names.
        (None, None) => left.cmp(right),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
    }
}

fn native_path(path: &VPath) -> Result<OsString, Error> {
    let mut output = OsString::new();
    let mut segments = path.segments().iter();
    if cfg!(windows) {
        let drive = segments
            .next()
            .and_then(|s| s.as_os_str().to_str())
            .filter(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic())
            .ok_or_else(|| invalid(Cause::UnsupportedForm, None))?;
        output.push(drive);
        output.push(":/");
    } else {
        output.push("/");
    }
    for (index, segment) in segments.enumerate() {
        if index > 0 {
            output.push("/");
        }
        output.push(segment.as_os_str());
    }
    Ok(output)
}

/// Worker-owned progress; polling reads it without invoking native/provider work.
pub(crate) struct ResolutionProgress {
    clock: Arc<dyn crate::Clock>,
    state: std::sync::Mutex<(std::time::Instant, crate::ListingDeadlinePolicy)>,
    locations: Vec<crate::locations::Location>,
}
impl ResolutionProgress {
    pub(crate) fn new(
        clock: Arc<dyn crate::Clock>,
        locations: Vec<crate::locations::Location>,
    ) -> Self {
        Self {
            state: std::sync::Mutex::new((clock.now(), crate::ListingDeadlinePolicy::default())),
            clock,
            locations,
        }
    }
    fn begin(&self, path: &VPath, kind: ProviderKind) {
        self.route(path, kind);
        self.mark();
    }
    pub(crate) fn mark(&self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).0 = self.clock.now();
    }
    fn route(&self, path: &VPath, kind: ProviderKind) {
        let class = crate::listing_deadline::classify_listing_budget(kind, path, &self.locations);
        self.state.lock().unwrap_or_else(|p| p.into_inner()).1 =
            crate::ListingBudgets::default().for_class(class);
    }
    pub(crate) fn observation(&self) -> quickthorn_api::DynamicResolutionProgress {
        let state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let elapsed = self.clock.now().saturating_duration_since(state.0);
        if elapsed >= state.1.stall_after {
            quickthorn_api::DynamicResolutionProgress::Stalled
        } else if elapsed >= state.1.slow_after {
            quickthorn_api::DynamicResolutionProgress::Slow
        } else {
            quickthorn_api::DynamicResolutionProgress::Normal
        }
    }
}

/// Stored templates are canonical syntax, never native-input converted again.
pub(crate) fn resolve_dynamic_pick(
    request: &mut DynamicResolutionRequest,
    target: &FavoriteTarget,
) -> Result<FavoriteTarget, Error> {
    let (template, scope) = match target {
        FavoriteTarget::Template { template } => (template, TemplateScope::Local),
        FavoriteTarget::RemoteTemplate { template, .. } => (template, TemplateScope::Remote),
        _ => return Ok(target.clone()),
    };
    let parsed = crate::parse_dynamic_template(template, scope)?;
    request
        .resolve(target, &parsed)
        .map(|r| r.destination.target)
}
pub(crate) fn validate_final_pick(target: &FavoriteTarget) -> Result<(), Error> {
    if let FavoriteTarget::Local { .. } = target {
        let path =
            favorite_local_path(target).map_err(|_| invalid(Cause::UnsupportedForm, None))?;
        let native = native_path(&path)?;
        if native_byte_len(&native) > MAX_PATH_BYTES {
            return Err(invalid(Cause::TooLong, None));
        }
        validate_native_fragment(&native, true).map_err(|cause| invalid(cause, None))?;
        parse_explicit_native_path(&native).map_err(|cause| invalid(cause, None))?;
    }
    Ok(())
}
