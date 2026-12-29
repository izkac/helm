//! Shared filename pattern matching (quick-filter semantics).
//!
//! Case-insensitive substring when the pattern has no wildcards; `*` / `?`
//! glob against the whole name otherwise. Used by the listing filter and by
//! find.

pub(crate) use quickthorn_vfs::name::{glob_match, BasenameExclusions};

/// Whether `pattern` selects glob mode (`*` or `?` present).
pub(crate) fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?')
}

/// Compiled glob simplified to a direct string predicate when the wildcard
/// structure has no interior `*` or `?` characters (e.g. `*`, `*lit*`,
/// `*lit`, `lit*`, `lit`). Matches `glob_match` identically without allocating
/// or converting each candidate name to `Vec<char>`.
#[derive(Clone)]
enum SimpleGlob {
    Any,
    Exact(String),
    Prefix(String),
    Suffix(String),
    Substring(Box<memchr::memmem::Finder<'static>>),
    Full(Vec<char>),
}

impl SimpleGlob {
    fn compile(pattern: &str) -> Self {
        if pattern.is_empty() {
            return Self::Exact(String::new());
        }
        let trimmed_start = pattern.trim_start_matches('*');
        if trimmed_start.is_empty() {
            return Self::Any;
        }
        let leading_star = trimmed_start.len() < pattern.len();
        let core = trimmed_start.trim_end_matches('*');
        let trailing_star = core.len() < trimmed_start.len();
        if !core.contains('*') && !core.contains('?') {
            return match (leading_star, trailing_star) {
                (true, true) => Self::Substring(Box::new(
                    memchr::memmem::Finder::new(core.as_bytes()).into_owned(),
                )),
                (true, false) => Self::Suffix(core.to_owned()),
                (false, true) => Self::Prefix(core.to_owned()),
                (false, false) => Self::Exact(core.to_owned()),
            };
        }
        Self::Full(pattern.chars().collect())
    }

    fn matches(&self, candidate: &str, name_chars: &mut Vec<char>) -> bool {
        match self {
            Self::Any => true,
            Self::Exact(lit) => candidate == lit,
            Self::Prefix(lit) => candidate.starts_with(lit.as_str()),
            Self::Suffix(lit) => candidate.ends_with(lit.as_str()),
            Self::Substring(finder) => finder.find(candidate.as_bytes()).is_some(),
            Self::Full(pattern) => {
                name_chars.clear();
                name_chars.extend(candidate.chars());
                glob_match(pattern, name_chars)
            }
        }
    }
}

/// One compiled name pattern, matched against many casefolded display names.
///
/// Pattern state is prepared once; glob mode reuses a scratch `char` buffer
/// so matching does not allocate per entry.
pub(crate) struct NameMatcher {
    pattern: SimpleGlob,
    name_chars: Vec<char>,
}

impl NameMatcher {
    /// Compile `pattern` (original casing). Casefolding and glob detection
    /// happen here, once.
    ///
    /// Test-only since the find engine moved to [`FindNameMatcher`] (the
    /// listing quick filter builds via [`Self::from_casefolded`]).
    #[cfg(test)]
    pub(crate) fn new(pattern: &str) -> Self {
        let casefolded_pattern = pattern.to_lowercase();
        Self::from_casefolded(&casefolded_pattern, is_glob_pattern(pattern))
    }

    /// Build from an already-casefolded pattern and an explicit glob flag —
    /// the listing filter path casefolds once in `set_filter` and reuses it.
    pub(crate) fn from_casefolded(casefolded_pattern: &str, is_glob: bool) -> Self {
        let pattern = if is_glob {
            SimpleGlob::compile(casefolded_pattern)
        } else if casefolded_pattern.is_empty() {
            SimpleGlob::Any
        } else {
            SimpleGlob::Substring(Box::new(
                memchr::memmem::Finder::new(casefolded_pattern.as_bytes()).into_owned(),
            ))
        };
        Self {
            pattern,
            name_chars: Vec::new(),
        }
    }

    /// Whether `casefolded_name` (already lowercased) matches this pattern.
    pub(crate) fn matches(&mut self, casefolded_name: &str) -> bool {
        self.pattern.matches(casefolded_name, &mut self.name_chars)
    }
}

/// One compiled find name-pattern alternative (OR'd with the others).
#[derive(Clone)]
enum FindNamePattern {
    /// Plain substring (stored casefolded when the matcher is insensitive).
    Substring(Box<memchr::memmem::Finder<'static>>),
    /// The whole name, literally (`exact` mode; casefolded when insensitive).
    Exact(String),
    /// Whole-name glob (simplified when possible, otherwise `Vec<char>`).
    Glob(SimpleGlob),
    /// Compiled regex, matched substring-style (`is_match`) against the
    /// ORIGINAL display name; case handling is baked in at compile time.
    Regex(regex::Regex),
}

/// Find name matcher: `;`-separated multi-pattern with OR semantics,
/// optional case sensitivity, and one [`quickthorn_api::FindNameMode`] for every
/// part.
///
/// Unlike [`NameMatcher`] (which takes a pre-casefolded name from the
/// listing filter), `matches` takes the ORIGINAL text (a name, or a
/// `/`-separated relative path) and casefolds internally when the matcher
/// is case-insensitive — regexes must see the original text.
///
/// # Unicode
///
/// * `text` / `wildcard` / `exact`, case-insensitive: pattern and text are
///   compared after [`str::to_lowercase`] — Unicode's full lowercase
///   mapping (with the final-sigma rule), not case folding: `ẞ` equals `ß`,
///   but `ß` never equals `ss`, and nothing is locale-specific (no Turkic
///   `İ`/`i` rule).
/// * Wildcard `?` matches exactly one `char` (Unicode scalar value) of the
///   compared text — never a byte. Case-insensitively that is the
///   lowercased text, where `İ` (U+0130) is two `char`s (`i` + U+0307).
/// * `regex`: the `regex` crate's syntax on the original text; `(?i)`-style
///   case-insensitivity uses its Unicode *simple* case folding (`ẞ` ≡ `ß`,
///   `K` ≡ Kelvin sign, `İ` ≡ nothing else). A part matches anywhere in the
///   text unless anchored.
///
/// `Clone` so each find worker thread matches with its own scratch buffer.
#[derive(Clone)]
pub(crate) struct FindNameMatcher {
    parts: Vec<FindNamePattern>,
    case_sensitive: bool,
    /// True when case-insensitive matching actually needs ASCII casefolding
    /// (false for digit/punctuation-only patterns like `*777*`, saving a copy
    /// and lowercase pass over every ASCII filename).
    needs_ascii_fold: bool,
    /// Scratch for glob matching so matching does not allocate per entry.
    name_chars: Vec<char>,
    /// Scratch for casefolding ASCII names without allocating per entry.
    folded: String,
}

impl FindNameMatcher {
    /// Compile `pattern` for find. Each non-empty trimmed `;` part is an
    /// independent alternative; an overall-empty pattern matches everything
    /// (same as [`NameMatcher`]). With `regex: true` every part compiles as
    /// a regular expression — an invalid part is a typed
    /// [`CoreError::InvalidNameRegex`] naming the offending part.
    ///
    /// Test-only shorthand since the find engine moved to [`Self::with_mode`].
    #[cfg(test)]
    pub(crate) fn new(
        pattern: &str,
        case_sensitive: bool,
        regex: bool,
    ) -> Result<Self, crate::error::CoreError> {
        let mode = if regex {
            quickthorn_api::FindNameMode::Regex
        } else {
            quickthorn_api::FindNameMode::Text
        };
        Self::with_mode(pattern, case_sensitive, mode)
    }

    /// Compile `pattern` with every `;` part read the `mode` way: `text`
    /// (substring, or a whole-text wildcard when the part has `*`/`?`),
    /// `wildcard` (always a whole-text wildcard), `exact` (the whole text,
    /// `*`/`?` literal) or `regex`.
    pub(crate) fn with_mode(
        pattern: &str,
        case_sensitive: bool,
        mode: quickthorn_api::FindNameMode,
    ) -> Result<Self, crate::error::CoreError> {
        use quickthorn_api::FindNameMode;
        let mut parts = Vec::new();
        for raw in pattern.split(';') {
            let part = raw.trim();
            if part.is_empty() {
                continue;
            }
            let compiled = if mode == FindNameMode::Regex {
                let re = regex::RegexBuilder::new(part)
                    .case_insensitive(!case_sensitive)
                    .build()
                    .map_err(|err| crate::error::CoreError::InvalidNameRegex {
                        pattern: part.to_owned(),
                        reason: err.to_string(),
                    })?;
                FindNamePattern::Regex(re)
            } else {
                let prepared = if case_sensitive {
                    part.to_owned()
                } else {
                    part.to_lowercase()
                };
                match mode {
                    FindNameMode::Exact => FindNamePattern::Exact(prepared),
                    FindNameMode::Wildcard => FindNamePattern::Glob(SimpleGlob::compile(&prepared)),
                    _ if is_glob_pattern(part) => {
                        FindNamePattern::Glob(SimpleGlob::compile(&prepared))
                    }
                    _ => FindNamePattern::Substring(Box::new(
                        memchr::memmem::Finder::new(prepared.as_bytes()).into_owned(),
                    )),
                }
            };
            parts.push(compiled);
        }
        let needs_ascii_fold = !case_sensitive
            && pattern
                .bytes()
                .any(|byte| byte.is_ascii_alphabetic() || byte >= 0x80);
        Ok(Self {
            parts,
            case_sensitive,
            needs_ascii_fold,
            name_chars: Vec::new(),
            folded: String::new(),
        })
    }

    /// Match a UTF-16 Windows filename without allocating for ASCII names up
    /// to 256 bytes (99%+ of real filenames). Falls back to [`Self::matches`]
    /// on non-ASCII or longer names.
    pub(crate) fn matches_wide(&mut self, wide: &[u16]) -> bool {
        if self.parts.is_empty() {
            return true;
        }
        if wide.len() <= 256 && wide.iter().all(|&unit| unit < 0x80) {
            let mut raw = [0u8; 256];
            for (dst, &unit) in raw.iter_mut().zip(wide.iter()) {
                *dst = unit as u8;
            }
            if let Ok(display_name) = std::str::from_utf8(&raw[..wide.len()]) {
                return self.matches_ascii(display_name);
            }
        }
        let owned = String::from_utf16_lossy(wide);
        self.matches(&owned)
    }

    fn matches_ascii(&mut self, display_name: &str) -> bool {
        let Self {
            parts,
            case_sensitive,
            needs_ascii_fold,
            name_chars,
            folded,
        } = self;
        let name: &str = if *case_sensitive || !*needs_ascii_fold {
            display_name
        } else {
            folded.clear();
            folded.push_str(display_name);
            folded.make_ascii_lowercase();
            folded.as_str()
        };
        parts.iter().any(|part| match part {
            FindNamePattern::Substring(finder) => finder.find(name.as_bytes()).is_some(),
            FindNamePattern::Exact(whole) => name == whole,
            FindNamePattern::Glob(glob) => glob.matches(name, name_chars),
            FindNamePattern::Regex(re) => re.is_match(display_name),
        })
    }

    /// Whether the original `display_name` matches any alternative.
    pub(crate) fn matches(&mut self, display_name: &str) -> bool {
        if self.parts.is_empty() {
            return true;
        }
        if display_name.is_ascii() {
            return self.matches_ascii(display_name);
        }
        // Disjoint field borrows: casefolding fills `folded` and glob
        // matching fills `name_chars` while `parts` stays shared.
        let Self {
            parts,
            case_sensitive,
            name_chars,
            ..
        } = self;
        let non_ascii_folded;
        let name: &str = if *case_sensitive {
            display_name
        } else {
            non_ascii_folded = display_name.to_lowercase();
            &non_ascii_folded
        };
        parts.iter().any(|part| match part {
            FindNamePattern::Substring(finder) => finder.find(name.as_bytes()).is_some(),
            FindNamePattern::Exact(whole) => name == whole,
            FindNamePattern::Glob(glob) => glob.matches(name, name_chars),
            FindNamePattern::Regex(re) => re.is_match(display_name),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substring_is_case_insensitive() {
        let mut m = NameMatcher::new("Read");
        assert!(m.matches("readme.md"));
        assert!(m.matches("readme"));
        assert!(!m.matches("notes.txt"));
    }

    #[test]
    fn glob_is_whole_name() {
        let mut m = NameMatcher::new("*.rs");
        assert!(m.matches("main.rs"));
        assert!(!m.matches("main.rs.bak"));
    }

    #[test]
    fn empty_pattern_matches_everything() {
        let mut m = NameMatcher::new("");
        assert!(m.matches("anything"));
        assert!(m.matches(""));
    }

    #[test]
    fn find_matcher_empty_pattern_matches_everything() {
        let mut m = FindNameMatcher::new("", false, false).expect("compile");
        assert!(m.matches("anything"));
        // Whitespace / empty `;` parts are ignored — still "match all".
        let mut m = FindNameMatcher::new(" ; ; ", true, false).expect("compile");
        assert!(m.matches("anything"));
    }

    /// ASCII names casefold in a reused buffer, others through
    /// `str::to_lowercase`; either way the result is what it always was.
    #[test]
    fn find_matcher_casefolds_ascii_and_unicode_names_alike() {
        let mut m = FindNameMatcher::new("readme", false, false).expect("compile");
        assert!(m.matches("README.md"));
        assert!(m.matches("ReadMe.txt"));
        assert!(
            !m.matches("notes.md"),
            "the reused buffer must not keep an earlier name"
        );
        // Word-final capital sigma folds to `ς`, which a char-by-char
        // lowercase would miss.
        let mut m = FindNameMatcher::new("οδος", false, false).expect("compile");
        assert!(m.matches("ΟΔΟΣ"));
        let mut m = FindNameMatcher::new("*.TXT", false, false).expect("compile");
        assert!(m.matches("Straße.txt"));
    }

    #[test]
    fn find_matcher_multi_pattern_or() {
        let mut m = FindNameMatcher::new("*.rs; README*", false, false).expect("compile");
        assert!(m.matches("main.rs"));
        assert!(m.matches("readme.md"));
        assert!(!m.matches("notes.txt"));
    }

    #[test]
    fn find_matcher_case_sensitivity() {
        let mut insensitive = FindNameMatcher::new("report", false, false).expect("compile");
        assert!(insensitive.matches("REPORT.TXT"));
        let mut sensitive = FindNameMatcher::new("report", true, false).expect("compile");
        assert!(!sensitive.matches("REPORT.TXT"));
        assert!(sensitive.matches("report.txt"));
        let mut sensitive_glob = FindNameMatcher::new("*.TXT", true, false).expect("compile");
        assert!(sensitive_glob.matches("REPORT.TXT"));
        assert!(!sensitive_glob.matches("report.txt"));
    }

    #[test]
    fn find_matcher_regex_substring_style_and_case() {
        let mut m = FindNameMatcher::new(r"^foo\d+\.txt$", false, true).expect("compile");
        assert!(m.matches("FOO12.TXT"), "regex folds case by default");
        assert!(m.matches("foo1.txt"));
        assert!(!m.matches("foo1.log"));
        // No whole-name anchoring: a bare pattern matches as a substring.
        let mut m = FindNameMatcher::new(r"oo\d", true, true).expect("compile");
        assert!(m.matches("xfoo1.txt"));
        let mut m = FindNameMatcher::new(r"^foo\d+\.txt$", true, true).expect("compile");
        assert!(
            !m.matches("FOO12.TXT"),
            "case-sensitive regex must not fold"
        );
    }

    #[test]
    fn find_matcher_invalid_regex_is_a_typed_error_naming_the_part() {
        let result = FindNameMatcher::new("ok.*; [", false, true);
        match result {
            Err(crate::error::CoreError::InvalidNameRegex { pattern, reason }) => {
                assert_eq!(pattern, "[");
                assert!(!reason.is_empty());
            }
            Err(other) => panic!("expected InvalidNameRegex, got {other:?}"),
            Ok(_) => panic!("an invalid regex part must fail construction"),
        }
    }

    #[test]
    fn simple_glob_matches_reference_glob_match() {
        let patterns = [
            "*", "**", "foo", "*foo*", "**foo**", "*.rs", "**.rs", "foo*", "foo**", "a*b", "f?o",
            "*?.txt", "",
        ];
        let names = [
            "",
            "foo",
            "foobar",
            "barfoo",
            "xfooy",
            "main.rs",
            "main.rs.bak",
            "ab",
            "axb",
            "fao",
            "a.txt",
            ".txt",
        ];
        let mut scratch = Vec::new();
        for pat in patterns {
            let compiled = SimpleGlob::compile(pat);
            let pat_chars: Vec<char> = pat.chars().collect();
            for name in names {
                let expected = glob_match(&pat_chars, &name.chars().collect::<Vec<_>>());
                let actual = compiled.matches(name, &mut scratch);
                assert_eq!(actual, expected, "pattern={pat:?} name={name:?}");
            }
        }
    }

    #[test]
    fn matches_wide_agrees_with_utf8_matches_across_ascii_unicode_and_long_names() {
        let long_name = format!("{}777{}", "a".repeat(200), "b".repeat(100));
        let names = [
            "file_777.txt",
            "FILE_777.TXT",
            "README.md",
            "café_777.rs",
            "ÜBER.txt",
            "plain.log",
            long_name.as_str(),
        ];
        for (pattern, case_sensitive) in [
            ("*777*", false),
            ("*777*", true),
            ("readme", false),
            ("readme", true),
            ("über", false),
            ("*.rs;*.md", false),
        ] {
            let mut m1 = FindNameMatcher::with_mode(
                pattern,
                case_sensitive,
                quickthorn_api::FindNameMode::Text,
            )
            .unwrap();
            let mut m2 = m1.clone();
            for name in names {
                let wide: Vec<u16> = name.encode_utf16().collect();
                assert_eq!(
                    m1.matches_wide(&wide),
                    m2.matches(name),
                    "pattern={pattern:?} cs={case_sensitive} name={name:?}"
                );
            }
        }
    }
}
