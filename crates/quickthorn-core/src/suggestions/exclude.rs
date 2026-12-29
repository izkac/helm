//! Segment-aware exclusion patterns.
//!
//! `*` and `?` stay inside one path segment. `**` spans whole segments.
//! Matching is a pair of forward DPs, so an adversarial run of `**` stays
//! linear in the pattern length times the segment count. The listing glob in
//! `name_filter` is a different matcher and is left alone.

use quickthorn_api::FavoriteTarget;

use super::roots::exclusion_case_folds;
use super::{SuggestionPath, SuggestionStoreError, MAX_EXCLUSION_PATTERNS, MAX_PATTERN_BYTES};

/// Compiled user exclusions. An empty matcher excludes nothing.
#[derive(Debug, Clone)]
pub struct ExclusionMatcher {
    patterns: Vec<Vec<Tok>>,
    fold: bool,
}

#[derive(Debug, Clone)]
enum Tok {
    Globstar,
    Segment(Vec<Atom>),
}

#[derive(Debug, Clone, Copy)]
enum Atom {
    Lit(char),
    Star,
    Any,
}

impl ExclusionMatcher {
    /// No patterns. Visits are kept.
    pub fn none() -> Self {
        Self {
            patterns: Vec::new(),
            fold: false,
        }
    }

    /// Whether `path` is excluded, and how many DP cells that decision read.
    ///
    /// `path` is an absolute folder written with `/` separators. A Windows
    /// drive path (`C:/...` or `C:\...`) is accepted too.
    pub fn excludes(&self, path: &str) -> (bool, u64) {
        if self.patterns.is_empty() {
            return (false, 0);
        }
        let mut evals = 0u64;
        let normalized = normalize_text(path);
        let folded = fold_text(&normalized, self.fold);
        let segments = split_segments(&folded);
        let excluded = self
            .patterns
            .iter()
            .any(|tokens| pattern_matches(tokens, &segments, &mut evals));
        (excluded, evals)
    }

    /// Purge predicate. Comparison folds; the stored path is not rewritten.
    pub fn matches_suggestion(&self, path: &SuggestionPath) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let SuggestionPath::Local { segments } = path;
        let target = FavoriteTarget::Local {
            segments: segments.clone(),
        };
        let display = crate::favorite_target_display(&target);
        self.excludes(&display).0
    }
}

/// Compile `patterns` using this platform's case rule.
pub fn compile_exclusions(
    patterns: &[&str],
    home: &str,
) -> Result<ExclusionMatcher, SuggestionStoreError> {
    compile_exclusions_with_case(patterns, home, exclusion_case_folds())
}

/// Compile `patterns`. `fold` is explicit so a test can prove both rules.
pub fn compile_exclusions_with_case(
    patterns: &[&str],
    home: &str,
    fold: bool,
) -> Result<ExclusionMatcher, SuggestionStoreError> {
    if patterns.len() > MAX_EXCLUSION_PATTERNS {
        return Err(SuggestionStoreError::ExclusionLimit {
            max: u32::try_from(MAX_EXCLUSION_PATTERNS).unwrap_or(u32::MAX),
        });
    }
    let mut compiled = Vec::with_capacity(patterns.len());
    for pattern in patterns {
        compiled.push(compile_one(pattern, home, fold)?);
    }
    Ok(ExclusionMatcher {
        patterns: compiled,
        fold,
    })
}

fn compile_one(pattern: &str, home: &str, fold: bool) -> Result<Vec<Tok>, SuggestionStoreError> {
    if pattern.len() > MAX_PATTERN_BYTES || pattern.chars().any(|ch| ch == '\0') {
        return Err(invalid(pattern));
    }
    let separators = pattern.replace('\\', "/");
    let expanded = expand_tilde(&separators, home).map_err(|_| invalid(pattern))?;
    let absolute = normalize_text(&expanded);
    if !absolute.starts_with('/') && !absolute.starts_with("**") {
        return Err(invalid(pattern));
    }
    let folded = fold_text(&absolute, fold);
    tokenize(&folded).map_err(|_| invalid(pattern))
}

fn invalid(pattern: &str) -> SuggestionStoreError {
    SuggestionStoreError::InvalidPattern {
        entry: pattern.to_owned(),
    }
}

fn expand_tilde(pattern: &str, home: &str) -> Result<String, ()> {
    let Some(rest) = pattern.strip_prefix('~') else {
        return Ok(pattern.to_owned());
    };
    let home = normalize_home(home)?;
    if rest.is_empty() {
        return Ok(home);
    }
    let Some(rest) = rest.strip_prefix('/') else {
        return Err(());
    };
    if home == "/" {
        return Ok(format!("/{rest}"));
    }
    Ok(format!("{home}/{rest}"))
}

fn normalize_home(home: &str) -> Result<String, ()> {
    if home.is_empty() {
        return Err(());
    }
    Ok(normalize_text(home))
}

fn normalize_text(text: &str) -> String {
    let text = text.replace('\\', "/");
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let letter = text.chars().next().unwrap_or('C');
        let rest = &text[2..];
        if let Some(rest) = rest.strip_prefix('/') {
            return format!("/{letter}/{rest}");
        }
        return format!("/{letter}");
    }
    text
}

fn fold_text(text: &str, fold: bool) -> String {
    if fold {
        text.to_lowercase()
    } else {
        text.to_owned()
    }
}

fn split_segments(path: &str) -> Vec<String> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .map(str::to_owned)
        .collect()
}

fn tokenize(pattern: &str) -> Result<Vec<Tok>, ()> {
    if pattern == "/" {
        return Ok(Vec::new());
    }
    let mut tokens = Vec::new();
    for (index, segment) in pattern.split('/').enumerate() {
        if segment.is_empty() {
            if index == 0 && pattern.starts_with('/') {
                continue;
            }
            return Err(());
        }
        push_segment(&mut tokens, segment);
    }
    Ok(tokens)
}

fn push_segment(tokens: &mut Vec<Tok>, segment: &str) {
    let chars: Vec<char> = segment.chars().collect();
    let mut atoms = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '*' && chars.get(index + 1) == Some(&'*') {
            if !atoms.is_empty() {
                tokens.push(Tok::Segment(std::mem::take(&mut atoms)));
            }
            tokens.push(Tok::Globstar);
            index += 2;
            continue;
        }
        if chars[index] == '*' {
            atoms.push(Atom::Star);
        } else if chars[index] == '?' {
            atoms.push(Atom::Any);
        } else {
            atoms.push(Atom::Lit(chars[index]));
        }
        index += 1;
    }
    if !atoms.is_empty() {
        tokens.push(Tok::Segment(atoms));
    }
}

fn pattern_matches(tokens: &[Tok], segments: &[String], evals: &mut u64) -> bool {
    let tokens_len = tokens.len();
    let segments_len = segments.len();
    let mut ok = vec![vec![false; segments_len + 1]; tokens_len + 1];
    ok[0][0] = true;
    for token_index in 0..=tokens_len {
        for segment_index in 0..=segments_len {
            *evals += 1;
            if !ok[token_index][segment_index] || token_index == tokens_len {
                continue;
            }
            match &tokens[token_index] {
                Tok::Globstar => {
                    ok[token_index + 1][segment_index] = true;
                    if segment_index < segments_len {
                        ok[token_index][segment_index + 1] = true;
                    }
                }
                Tok::Segment(atoms) => {
                    if segment_index < segments_len
                        && segment_matches(atoms, &segments[segment_index], evals)
                    {
                        ok[token_index + 1][segment_index + 1] = true;
                    }
                }
            }
        }
    }
    ok[tokens_len].iter().any(|hit| *hit)
}

fn segment_matches(atoms: &[Atom], text: &str, evals: &mut u64) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let atom_len = atoms.len();
    let char_len = chars.len();
    let mut ok = vec![vec![false; char_len + 1]; atom_len + 1];
    ok[0][0] = true;
    for atom_index in 0..=atom_len {
        for char_index in 0..=char_len {
            *evals += 1;
            if !ok[atom_index][char_index] || atom_index == atom_len {
                continue;
            }
            match atoms[atom_index] {
                Atom::Star => {
                    ok[atom_index + 1][char_index] = true;
                    if char_index < char_len {
                        ok[atom_index][char_index + 1] = true;
                    }
                }
                Atom::Any => {
                    if char_index < char_len {
                        ok[atom_index + 1][char_index + 1] = true;
                    }
                }
                Atom::Lit(expected) => {
                    if chars.get(char_index) == Some(&expected) {
                        ok[atom_index + 1][char_index + 1] = true;
                    }
                }
            }
        }
    }
    ok[atom_len][char_len]
}
