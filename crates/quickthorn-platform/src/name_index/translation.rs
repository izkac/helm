use super::BackendId;
use thiserror::Error;

const SPOTLIGHT_PREFIX: &str = "kMDItemFSName ==[cd] \"";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMode {
    Text,
    Wildcard,
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the name criterion cannot be translated safely for this index")]
pub struct Ineligible;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendQuery {
    backend: BackendId,
    argument: String,
}

impl BackendQuery {
    pub fn backend(&self) -> BackendId {
        self.backend
    }

    /// The pattern as one argument to the backend or one IPC search term.
    pub fn argument(&self) -> &str {
        &self.argument
    }

    /// Reference matcher for the emitted subset of the backend's syntax.
    /// Models the guaranteed ASCII-insensitive matches. A backend may also
    /// match more names, e.g. Spotlight's diacritic-insensitive comparison.
    pub fn matches(&self, basename: &str) -> bool {
        let quoted = |prefix| {
            self.argument
                .strip_prefix(prefix)
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or_default()
        };
        let (pattern, locate) = match self.backend {
            BackendId::Everything => {
                let pattern = self
                    .argument
                    .strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .unwrap_or(&self.argument);
                if !pattern.contains(['*', '?']) {
                    return basename
                        .to_ascii_lowercase()
                        .contains(&pattern.to_ascii_lowercase());
                }
                (pattern, false)
            }
            BackendId::Spotlight => (quoted(SPOTLIGHT_PREFIX), false),
            BackendId::Plocate | BackendId::Mlocate => (self.argument.as_str(), true),
        };
        let mut tokens = Vec::new();
        let mut chars = pattern.chars();
        while let Some(c) = chars.next() {
            let token = match c {
                '*' => Token::Star,
                '?' => Token::One,
                '\\' => match chars.next() {
                    Some(literal) => Token::Literal(literal.to_ascii_lowercase()),
                    None => return false,
                },
                '[' if locate => {
                    let literal = match chars.next() {
                        Some('\\') => chars.next(),
                        value => value,
                    };
                    let (Some(literal), Some(']')) = (literal, chars.next()) else {
                        return false;
                    };
                    Token::Literal(literal.to_ascii_lowercase())
                }
                literal => Token::Literal(literal.to_ascii_lowercase()),
            };
            tokens.push(token);
        }
        glob_matches(&tokens, &basename.to_ascii_lowercase())
    }
}

/// Translate each nonempty, trimmed Find alternative into a separate query.
/// Failing any alternative makes the whole criterion ineligible.
pub fn translate(
    backend: BackendId,
    pattern: &str,
    mode: NameMode,
) -> Result<Vec<BackendQuery>, Ineligible> {
    let queries = alternatives(pattern)
        .map(|part| translate_part(backend, part, mode))
        .collect::<Result<Vec<_>, _>>()?;
    if queries.is_empty() {
        return Err(Ineligible);
    }
    Ok(queries)
}

fn alternatives(pattern: &str) -> impl Iterator<Item = &str> {
    pattern
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

fn is_glob(part: &str, mode: NameMode) -> bool {
    mode == NameMode::Wildcard || (mode == NameMode::Text && part.contains(['*', '?']))
}

fn translate_part(
    backend: BackendId,
    part: &str,
    mode: NameMode,
) -> Result<BackendQuery, Ineligible> {
    // Only the known i/k variants below can be translated without relying
    // on a backend's Unicode case tables. This also rejects combining dot
    // and dotted capital I, whose lowercase expands to two scalars.
    if part
        .chars()
        .any(|c| c.is_ascii_control() || c == '/' || (!c.is_ascii() && !matches!(c, 'K' | 'ı')))
    {
        return Err(Ineligible);
    }

    let wildcard = is_glob(part, mode);
    let substring = mode == NameMode::Text && !wildcard;
    let mut tokens = Vec::new();
    if substring {
        tokens.push(Token::Star);
    }
    for c in part.chars() {
        let token = match c {
            // A backend's wildcard may count source bytes, UTF-16 code units,
            // or characters. Find counts Unicode lowercase scalars.
            '*' | '?' if wildcard => Token::Star,
            // These folds can match a single non-ASCII source character.
            // A one-character wildcard covers them without dropping the position.
            'i' | 'I' | 'ı' | 'k' | 'K' | 'K' => Token::One,
            c => Token::Literal(c),
        };
        if token != Token::Star || tokens.last() != Some(&Token::Star) {
            tokens.push(token);
        }
    }
    if substring && tokens.last() != Some(&Token::Star) {
        tokens.push(Token::Star);
    }

    let mut argument = String::new();
    match backend {
        BackendId::Spotlight => argument.push_str(SPOTLIGHT_PREFIX),
        BackendId::Everything | BackendId::Plocate | BackendId::Mlocate => {}
    }
    let force_locate_glob = tokens
        .iter()
        .all(|token| matches!(token, Token::Literal(_)));
    for (index, token) in tokens.into_iter().enumerate() {
        let c = match token {
            Token::Star => {
                argument.push('*');
                continue;
            }
            Token::One => {
                argument.push('?');
                continue;
            }
            Token::Literal(c) => c,
        };
        match backend {
            BackendId::Everything if matches!(c, '"' | '\\' | ':' | '&' | '*' | '?') => {
                return Err(Ineligible);
            }
            BackendId::Spotlight if matches!(c, '*' | '?') => return Err(Ineligible),
            BackendId::Spotlight if matches!(c, '"' | '\\') => argument.push('\\'),
            BackendId::Plocate | BackendId::Mlocate if force_locate_glob && index == 0 => {
                // Both locate implementations treat patterns with no active
                // metacharacters as substrings. A singleton class anchors
                // the entire pattern without changing the literal.
                argument.push('[');
                if matches!(c, '!' | '^' | ']' | '[' | '\\') {
                    argument.push('\\');
                }
                argument.push(c);
                argument.push(']');
                continue;
            }
            BackendId::Plocate | BackendId::Mlocate
                if matches!(c, '*' | '?' | '[' | ']' | '\\') =>
            {
                argument.push('\\');
            }
            _ => {}
        }
        argument.push(c);
    }
    match backend {
        BackendId::Spotlight => argument.push('"'),
        BackendId::Everything if argument.contains([' ', '|', '!', '<', '>']) => {
            argument.insert(0, '"');
            argument.push('"');
        }
        _ => {}
    }
    Ok(BackendQuery { backend, argument })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    Star,
    One,
    Literal(char),
}

/// Reference for quickthorn-core's FindNameMatcher for the eligible name modes.
pub fn find_name_matches(
    pattern: &str,
    mode: NameMode,
    case_sensitive: bool,
    basename: &str,
) -> bool {
    let mut parts = alternatives(pattern).peekable();
    if parts.peek().is_none() {
        return true;
    }
    let lower = |value: &str| {
        if case_sensitive {
            value.to_owned()
        } else {
            value.to_lowercase()
        }
    };
    let name = lower(basename);
    parts.any(|part| {
        let pattern = lower(part);
        if is_glob(part, mode) {
            let tokens: Vec<_> = pattern
                .chars()
                .map(|c| match c {
                    '*' => Token::Star,
                    '?' => Token::One,
                    c => Token::Literal(c),
                })
                .collect();
            glob_matches(&tokens, &name)
        } else if mode == NameMode::Exact {
            name == pattern
        } else {
            name.contains(&pattern)
        }
    })
}

fn glob_matches(pattern: &[Token], name: &str) -> bool {
    let name: Vec<_> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let mut star = None;
    while let Some(&next) = name.get(ni) {
        match pattern.get(pi) {
            Some(Token::Star) => {
                star = Some((pi + 1, ni));
                pi += 1;
            }
            Some(Token::One) => {
                pi += 1;
                ni += 1;
            }
            Some(Token::Literal(c)) if *c == next => {
                pi += 1;
                ni += 1;
            }
            _ => {
                let Some((after_star, previous_end)) = star else {
                    return false;
                };
                pi = after_star;
                ni = previous_end + 1;
                star = Some((pi, ni));
            }
        }
    }
    pattern[pi..].iter().all(|token| *token == Token::Star)
}
