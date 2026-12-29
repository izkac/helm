//! Bounded parsing for explicit dynamic targets. This module never resolves a path.
use std::ffi::OsString;

use quickthorn_api::{
    DynamicDraftWarning, DynamicTargetClass, DynamicTargetError, NativeVariablePolicy,
    TemplateProblem,
};

pub const MAX_TEMPLATE_BYTES: usize = 4096;
pub const MAX_TEMPLATE_TOKENS: usize = 32;
pub const MAX_TEMPLATE_ENV_NAME_BYTES: usize = 128;
pub const MAX_TEMPLATE_PATTERN_BYTES: usize = 255;

/// Shared native lookup seam for input warnings and resolution snapshots.
/// Implementations follow the host platform's environment-name case rules.
/// Injected lookups and snapshot caches share `quickthorn_platform::environment::names_equal`.
pub trait EnvLookup: Send + Sync {
    fn var_os(&self, name: &str) -> Option<OsString>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemEnvLookup;

impl EnvLookup for SystemEnvLookup {
    fn var_os(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedTemplateInput {
    pub template: ParsedTemplate,
    pub warnings: Vec<DynamicDraftWarning>,
}

/// Prepare explicit dynamic editor/CLI input for display before Save. Undefined
/// variables are warnings, so valid syntax remains saveable on another machine.
/// Validation errors address the entered text's UTF-8 bytes. Successful parsed
/// parts still address `canonical_text()`, like the canonical parser and store.
pub fn prepare_dynamic_template_input(
    text: &str,
    scope: TemplateScope,
    policy: NativeVariablePolicy,
    environment: &dyn EnvLookup,
) -> Result<PreparedTemplateInput, DynamicTargetError> {
    let template = canonicalize_dynamic_input(text, scope, policy)?;
    let mut seen: Vec<&str> = Vec::new();
    let mut warnings = Vec::new();
    for part in template
        .segments()
        .iter()
        .flat_map(|segment| &segment.parts)
    {
        if let TemplatePartKind::Token(TemplateToken::Env(name)) = &part.kind {
            if seen
                .iter()
                .any(|seen| quickthorn_platform::environment::names_equal(seen, name))
            {
                continue;
            }
            seen.push(name);
            if environment.var_os(name).is_none() {
                warnings.push(DynamicDraftWarning::UndefinedVariable { name: name.clone() });
            }
        }
    }
    Ok(PreparedTemplateInput { template, warnings })
}

/// Pure syntax conversion: safe during workspace capture; never reads native inputs.
pub(crate) fn canonicalize_dynamic_input(
    text: &str,
    scope: TemplateScope,
    policy: NativeVariablePolicy,
) -> Result<ParsedTemplate, DynamicTargetError> {
    let original = text;
    let text = if scope == TemplateScope::Remote {
        // A single editor slash denotes the saved connection's root. Canonical
        // API/store text goes directly to parse_dynamic_template instead.
        if text.starts_with("//") {
            return Err(invalid(0, TemplateProblem::InvalidRemotePath, None));
        }
        text.strip_prefix('/').unwrap_or(text)
    } else {
        text
    };
    canonicalize_dynamic_save_input(text, scope, policy).map_err(|mut error| {
        if let DynamicTargetError::InvalidTemplate { offset, .. }
        | DynamicTargetError::LocalOnlyToken { offset, .. } = &mut error
        {
            let canonical_offset = *offset as usize;
            let mut entered_offset = canonical_offset;
            // Save's pre-conversion length error already uses entered bytes.
            if policy == NativeVariablePolicy::Convert && text.len() <= MAX_TEMPLATE_BYTES {
                let mut anchor = (0, 0);
                let mut origin = None;
                convert_native_variables_with(text, |source, consumed, output, emitted| {
                    if canonical_offset >= output + emitted {
                        anchor = (output + emitted, source + consumed);
                    } else if canonical_offset >= output {
                        // Generated syntax has no individual entered characters.
                        origin = Some(source);
                    }
                });
                entered_offset =
                    origin.unwrap_or_else(|| anchor.1 + canonical_offset.saturating_sub(anchor.0));
            }
            // Only explicit remote editor input strips this leading slash.
            let leading =
                usize::from(scope == TemplateScope::Remote && text.len() < original.len());
            *offset = (entered_offset + leading) as u32;
        }
        error
    })
}

/// Explicit Add/Edit input has the canonical wire path boundary: unlike draft
/// text preparation, a remote leading slash is never silently removed on Save.
pub(crate) fn canonicalize_dynamic_save_input(
    text: &str,
    scope: TemplateScope,
    policy: NativeVariablePolicy,
) -> Result<ParsedTemplate, DynamicTargetError> {
    if text.len() > MAX_TEMPLATE_BYTES {
        return Err(invalid(
            MAX_TEMPLATE_BYTES,
            TemplateProblem::LimitExceeded,
            None,
        ));
    }
    let canonical = match policy {
        NativeVariablePolicy::Convert => convert_native_variables(text),
        NativeVariablePolicy::Literal => text.to_owned(),
    };
    parse_dynamic_template(&canonical, scope)
}

fn convert_native_variables(text: &str) -> String {
    convert_native_variables_with(text, |_, _, _, _| {})
}

fn convert_native_variables_with(
    text: &str,
    mut replacement: impl FnMut(usize, usize, usize, usize),
) -> String {
    let mut canonical = String::with_capacity(text.len());
    let mut cursor = 0;
    while cursor < text.len() {
        let tail = &text[cursor..];
        // Never reinterpret an existing token's environment name or glob. Brace
        // escapes are copied individually, allowing native references in text.
        if tail.starts_with("{{") || tail.starts_with("}}") {
            canonical.push_str(&tail[..2]);
            cursor += 2;
            continue;
        }
        if tail.starts_with('{') {
            if let Some(end) = tail.find('}') {
                canonical.push_str(&tail[..=end]);
                cursor += end + 1;
                continue;
            }
        }
        if let Some((name, consumed)) = native_variable(tail) {
            replacement(
                cursor,
                consumed,
                canonical.len(),
                "{env:}".len() + name.len(),
            );
            canonical.push_str("{env:");
            canonical.push_str(name);
            canonical.push('}');
            cursor += consumed;
            continue;
        }
        let Some(ch) = tail.chars().next() else { break };
        canonical.push(ch);
        cursor += ch.len_utf8();
    }
    canonical
}

#[cfg(windows)]
fn native_variable(tail: &str) -> Option<(&str, usize)> {
    let value = tail.strip_prefix('%')?;
    let end = value.find('%')?;
    let name = &value[..end];
    if name.is_empty()
        || name
            .chars()
            .any(|ch| matches!(ch, '/' | '\\' | '{' | '}' | '=') || ch.is_control())
    {
        return None;
    }
    Some((name, end + 2))
}

#[cfg(not(windows))]
fn native_variable(tail: &str) -> Option<(&str, usize)> {
    let value = tail.strip_prefix('$')?;
    if let Some(braced) = value.strip_prefix('{') {
        let end = braced.find('}')?;
        return Some((&braced[..end], end + 3));
    }
    let mut bytes = value.bytes();
    if !bytes
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == b'_')
    {
        return None;
    }
    let end = value
        .bytes()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == b'_')
        .count();
    Some((&value[..end], end + 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateScope {
    Local,
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateToken {
    Year,
    Month,
    Day,
    YearMonth,
    YearMonthDay,
    Home,
    Desktop,
    Documents,
    Downloads,
    Repo,
    Env(String),
    Newest(String),
}

impl TemplateToken {
    pub fn canonical_name(&self) -> String {
        match self {
            Self::Year => "yyyy".into(),
            Self::Month => "mm".into(),
            Self::Day => "dd".into(),
            Self::YearMonth => "yyyy-mm".into(),
            Self::YearMonthDay => "yyyy-mm-dd".into(),
            Self::Home => "home".into(),
            Self::Desktop => "desktop".into(),
            Self::Documents => "documents".into(),
            Self::Downloads => "downloads".into(),
            Self::Repo => "repo".into(),
            Self::Env(name) => format!("env:{name}"),
            Self::Newest(pattern) => format!("newest:{pattern}"),
        }
    }

    fn is_base(&self) -> bool {
        matches!(
            self,
            Self::Home | Self::Desktop | Self::Documents | Self::Downloads | Self::Repo
        )
    }

    fn is_date(&self) -> bool {
        matches!(
            self,
            Self::Year | Self::Month | Self::Day | Self::YearMonth | Self::YearMonthDay
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatePartKind {
    Literal(String),
    Token(TemplateToken),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplatePart {
    pub offset: u32,
    pub kind: TemplatePartKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSegment {
    pub offset: u32,
    pub parts: Vec<TemplatePart>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTemplate {
    canonical: String,
    scope: TemplateScope,
    segments: Vec<TemplateSegment>,
    class: DynamicTargetClass,
}

impl ParsedTemplate {
    pub fn canonical_text(&self) -> &str {
        &self.canonical
    }

    pub fn scope(&self) -> TemplateScope {
        self.scope
    }

    pub fn segments(&self) -> &[TemplateSegment] {
        &self.segments
    }

    pub fn class(&self) -> DynamicTargetClass {
        self.class
    }
}

fn invalid(offset: usize, problem: TemplateProblem, token: Option<&str>) -> DynamicTargetError {
    DynamicTargetError::InvalidTemplate {
        record_id: None,
        offset: offset as u32,
        problem,
        token: token.map(str::to_owned),
        suggestion: None,
    }
}

fn parse_token(text: &str, offset: usize) -> Result<TemplateToken, DynamicTargetError> {
    let token = match text {
        "yyyy" => TemplateToken::Year,
        "mm" => TemplateToken::Month,
        "dd" => TemplateToken::Day,
        "yyyy-mm" => TemplateToken::YearMonth,
        "yyyy-mm-dd" => TemplateToken::YearMonthDay,
        "home" => TemplateToken::Home,
        "desktop" => TemplateToken::Desktop,
        "documents" => TemplateToken::Documents,
        "downloads" => TemplateToken::Downloads,
        "repo" => TemplateToken::Repo,
        "" => return Err(invalid(offset, TemplateProblem::EmptyToken, Some(text))),
        _ => {
            if let Some(name) = text.strip_prefix("env:") {
                validate_argument(name, offset, true)?;
                return Ok(TemplateToken::Env(name.into()));
            }
            if let Some(pattern) = text.strip_prefix("newest:") {
                validate_argument(pattern, offset, false)?;
                return Ok(TemplateToken::Newest(pattern.into()));
            }
            // Only token keywords are case-sensitive; environment names/patterns
            // retain their original spelling in a correction.
            let (keyword, argument) = text
                .split_once(':')
                .map_or((text, None), |(key, arg)| (key, Some(arg)));
            let lower = keyword.to_ascii_lowercase();
            let known = if argument.is_some() {
                matches!(lower.as_str(), "env" | "newest")
            } else {
                matches!(
                    lower.as_str(),
                    "yyyy"
                        | "mm"
                        | "dd"
                        | "yyyy-mm"
                        | "yyyy-mm-dd"
                        | "home"
                        | "desktop"
                        | "documents"
                        | "downloads"
                        | "repo"
                )
            };
            if known && keyword != lower {
                let corrected = argument.map_or(lower.clone(), |arg| format!("{lower}:{arg}"));
                return Err(DynamicTargetError::InvalidTemplate {
                    record_id: None,
                    offset: offset as u32,
                    problem: TemplateProblem::WrongCase,
                    token: Some(text.into()),
                    suggestion: Some(format!("{{{corrected}}}")),
                });
            }
            return Err(invalid(offset, TemplateProblem::UnknownToken, Some(text)));
        }
    };
    Ok(token)
}

fn validate_argument(
    value: &str,
    offset: usize,
    environment: bool,
) -> Result<(), DynamicTargetError> {
    let (max, problem) = if environment {
        (MAX_TEMPLATE_ENV_NAME_BYTES, TemplateProblem::InvalidName)
    } else {
        (MAX_TEMPLATE_PATTERN_BYTES, TemplateProblem::InvalidPattern)
    };
    if value.len() > max {
        return Err(invalid(offset, TemplateProblem::LimitExceeded, None));
    }
    if value.is_empty()
        || value.chars().any(|ch| {
            matches!(ch, '/' | '\\' | '{' | '}') || (environment && (ch == '=' || ch.is_control()))
        })
    {
        return Err(invalid(offset, problem, None));
    }
    Ok(())
}

fn separator(ch: char, scope: TemplateScope) -> bool {
    ch == '/' || (scope == TemplateScope::Local && cfg!(windows) && ch == '\\')
}

fn push_literal(parts: &mut Vec<TemplatePart>, ch: char, offset: usize) {
    if let Some(TemplatePart {
        kind: TemplatePartKind::Literal(value),
        ..
    }) = parts.last_mut()
    {
        value.push(ch);
    } else {
        parts.push(TemplatePart {
            offset: offset as u32,
            kind: TemplatePartKind::Literal(ch.into()),
        });
    }
}

/// Parse canonical stored text, without native-variable conversion or lookups.
/// Literal favorite targets must never be passed to this function.
pub fn parse_dynamic_template(
    text: &str,
    scope: TemplateScope,
) -> Result<ParsedTemplate, DynamicTargetError> {
    if text.len() > MAX_TEMPLATE_BYTES {
        return Err(invalid(
            MAX_TEMPLATE_BYTES,
            TemplateProblem::LimitExceeded,
            None,
        ));
    }
    if scope == TemplateScope::Remote
        && (text.starts_with('/')
            || text.ends_with('/')
            || text.contains("//")
            || text.contains('\\')
            || text.as_bytes().get(1) == Some(&b':'))
    {
        return Err(invalid(0, TemplateProblem::InvalidRemotePath, None));
    }
    let mut segments = Vec::new();
    let mut parts = Vec::new();
    let mut segment_offset = 0;
    let mut cursor = 0;
    let mut tokens = 0;
    while cursor < text.len() {
        let tail = &text[cursor..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            push_literal(
                &mut parts,
                if tail.starts_with("{{") { '{' } else { '}' },
                cursor,
            );
            cursor += 2;
            continue;
        }
        if tail.starts_with('{') {
            let end = tail
                .find('}')
                .ok_or_else(|| invalid(cursor, TemplateProblem::UnclosedToken, None))?;
            let token = parse_token(&tail[1..end], cursor)?;
            tokens += 1;
            if tokens > MAX_TEMPLATE_TOKENS {
                return Err(invalid(cursor, TemplateProblem::LimitExceeded, None));
            }
            if scope == TemplateScope::Remote && !token.is_date() {
                return Err(DynamicTargetError::LocalOnlyToken {
                    record_id: None,
                    token: token.canonical_name(),
                    offset: cursor as u32,
                });
            }
            parts.push(TemplatePart {
                offset: cursor as u32,
                kind: TemplatePartKind::Token(token),
            });
            cursor += end + 1;
            continue;
        }
        let Some(ch) = tail.chars().next() else { break };
        if ch == '}' {
            return Err(invalid(cursor, TemplateProblem::UnescapedBrace, None));
        }
        if separator(ch, scope) {
            if !parts.is_empty() {
                segments.push(TemplateSegment {
                    offset: segment_offset as u32,
                    parts: std::mem::take(&mut parts),
                });
            }
            segment_offset = cursor + ch.len_utf8();
        } else {
            push_literal(&mut parts, ch, cursor);
        }
        cursor += ch.len_utf8();
    }
    if !parts.is_empty() {
        segments.push(TemplateSegment {
            offset: segment_offset as u32,
            parts,
        });
    }

    let mut base = false;
    let mut newest = false;
    let mut class = DynamicTargetClass::NoIo;
    // Repetitions take precedence over placement, identifying the second token.
    for part in segments.iter().flat_map(|segment| &segment.parts) {
        if let TemplatePartKind::Token(token) = &part.kind {
            let repeated = if token.is_base() {
                std::mem::replace(&mut base, true).then_some(TemplateProblem::RepeatedBase)
            } else if matches!(token, TemplateToken::Newest(_)) {
                std::mem::replace(&mut newest, true).then_some(TemplateProblem::RepeatedNewest)
            } else {
                None
            };
            if let Some(problem) = repeated {
                return Err(invalid(
                    part.offset as usize,
                    problem,
                    Some(&token.canonical_name()),
                ));
            }
            if matches!(token, TemplateToken::Repo | TemplateToken::Newest(_)) {
                class = DynamicTargetClass::FileSystem;
            }
        }
    }
    for (index, segment) in segments.iter().enumerate() {
        if matches!(&segment.parts[..], [TemplatePart { kind: TemplatePartKind::Literal(value), .. }] if value == "." || value == "..")
        {
            return Err(invalid(
                segment.offset as usize,
                TemplateProblem::Traversal,
                None,
            ));
        }
        for part in &segment.parts {
            if let TemplatePartKind::Token(token) = &part.kind {
                if (token.is_base() && (part.offset != 0 || index != 0 || segment.parts.len() != 1))
                    || (matches!(token, TemplateToken::Newest(_))
                        && (index + 1 != segments.len()
                            || segment.parts.len() != 1
                            || text.ends_with(['/', '\\'])))
                {
                    return Err(invalid(
                        part.offset as usize,
                        TemplateProblem::MisplacedToken,
                        Some(&token.canonical_name()),
                    ));
                }
            }
        }
    }
    let starts_with_token = segments.first().and_then(|segment| segment.parts.first()).is_some_and(|part| {
        part.offset == 0 && matches!(&part.kind, TemplatePartKind::Token(token) if token.is_base() || matches!(token, TemplateToken::Env(_)))
    });
    let drive_absolute = cfg!(windows)
        && text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && text.as_bytes().get(1) == Some(&b':')
        && text
            .get(2..)
            .is_some_and(|rest| rest.starts_with(['/', '\\']));
    if scope == TemplateScope::Local
        && !starts_with_token
        && !text.starts_with('/')
        && !drive_absolute
    {
        return Err(invalid(0, TemplateProblem::RelativeTemplate, None));
    }
    Ok(ParsedTemplate {
        canonical: text.into(),
        scope,
        segments,
        class,
    })
}
