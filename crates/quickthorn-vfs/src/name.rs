//! Platform-native entry names and basename wildcard matching.

use std::ffi::{OsStr, OsString};
use std::fmt::{self, Debug};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Immutable platform-native entry name with total ordering and cheap clones.
///
/// Provides exact round-trip for operations via [`as_os_str()`](Self::as_os_str)
/// and lossy UTF-8 display via [`display()`](Self::display).
#[derive(Clone)]
pub struct VfsName {
    inner: Arc<OsStr>,
}

impl VfsName {
    /// Borrow this name as an `OsStr`.
    pub fn as_os_str(&self) -> &OsStr {
        &self.inner
    }

    /// Display this name as a lossy UTF-8 string.
    pub fn display(&self) -> String {
        self.inner.to_string_lossy().into_owned()
    }
}

impl From<Arc<OsStr>> for VfsName {
    fn from(inner: Arc<OsStr>) -> Self {
        Self { inner }
    }
}

impl From<&OsStr> for VfsName {
    fn from(s: &OsStr) -> Self {
        Self {
            inner: Arc::from(s),
        }
    }
}

impl From<OsString> for VfsName {
    fn from(s: OsString) -> Self {
        Self {
            inner: Arc::from(s),
        }
    }
}

impl From<&str> for VfsName {
    fn from(s: &str) -> Self {
        Self {
            inner: Arc::from(OsStr::new(s)),
        }
    }
}

impl From<String> for VfsName {
    fn from(s: String) -> Self {
        Self {
            inner: Arc::from(OsString::from(s)),
        }
    }
}

impl Debug for VfsName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VfsName")
            .field("inner", &self.inner)
            .finish()
    }
}

impl PartialEq for VfsName {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl Eq for VfsName {}

impl PartialOrd for VfsName {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VfsName {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.inner.cmp(&other.inner)
    }
}

impl Hash for VfsName {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.hash(state);
    }
}

/// Whole-string glob match: `pattern`/`name` are assumed already casefolded
/// `char`s. `*` matches any run (including empty); `?` matches exactly one
/// char. The match must cover the entire `name`.
pub fn glob_match(pattern: &[char], name: &[char]) -> bool {
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;

    while ni < name.len() {
        // `*` is tested BEFORE the literal-equality arm: a pattern `*` meeting
        // a literal `*` in the NAME must not degrade to a one-char literal.
        if pi < pattern.len() && pattern[pi] == '*' {
            star = Some((pi + 1, ni));
            pi += 1;
        } else if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == name[ni]) {
            pi += 1;
            ni += 1;
        } else if let Some((sp, sn)) = star {
            pi = sp;
            ni = sn + 1;
            star = Some((sp, ni));
        } else {
            return false;
        }
    }
    pattern[pi..].iter().all(|&c| c == '*')
}

/// Compiled basename exclusion patterns for Find and transfer filtering.
///
/// Each pattern covers the whole name. `*` matches any run of characters and
/// `?` matches one character. Other characters match literally. Any matching
/// pattern excludes the name. Case-insensitive matching lowercases both the
/// pattern and the name with `str::to_lowercase`.
///
/// Each worker can clone the matcher to use its own scratch buffers.
#[derive(Clone)]
pub struct BasenameExclusions {
    patterns: Vec<Vec<char>>,
    case_sensitive: bool,
    name_chars: Vec<char>,
    folded: String,
}

impl BasenameExclusions {
    /// Compile `patterns` (validated upstream: non-blank basenames).
    pub fn new(patterns: &[String], case_sensitive: bool) -> Self {
        Self {
            patterns: patterns
                .iter()
                .map(|pattern| {
                    if case_sensitive {
                        pattern.chars().collect()
                    } else {
                        pattern.to_lowercase().chars().collect()
                    }
                })
                .collect(),
            case_sensitive,
            name_chars: Vec::new(),
            folded: String::new(),
        }
    }

    /// Whether any pattern matches the whole `display_name`. Reuses its
    /// scratch buffers, so ASCII names allocate only when a name is longer
    /// than any seen before (and nothing is done without patterns).
    pub fn matches(&mut self, display_name: &str) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let Self {
            patterns,
            case_sensitive,
            name_chars,
            folded,
        } = self;
        let non_ascii_folded;
        let name: &str = if *case_sensitive {
            display_name
        } else if display_name.is_ascii() {
            folded.clear();
            folded.push_str(display_name);
            folded.make_ascii_lowercase();
            folded.as_str()
        } else {
            non_ascii_folded = display_name.to_lowercase();
            &non_ascii_folded
        };
        name_chars.clear();
        name_chars.extend(name.chars());
        patterns
            .iter()
            .any(|pattern| glob_match(pattern, name_chars))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn basename_exclusions_match_whole_names_case_insensitively() {
        use crate::name::{glob_match, BasenameExclusions};

        let names = ["debug.log", "BUILD.LOG", "debug.log.bak", "catalog"];
        let mut exclusions = BasenameExclusions::new(&["*.LOG".to_owned()], false);
        let matched: Vec<_> = names
            .into_iter()
            .filter(|name| exclusions.matches(name))
            .collect();
        assert_eq!(matched, ["debug.log", "BUILD.LOG"]);

        let pattern: Vec<_> = "*.LOG".chars().collect();
        let name: Vec<_> = "BUILD.LOG".chars().collect();
        assert!(glob_match(&pattern, &name));
    }

    #[test]
    fn ux_d5_name_clones_share_native_storage() {
        let name = VfsName::from("captured-native-name.txt");
        let clones = (0..2000).map(|_| name.clone()).collect::<Vec<_>>();
        assert!(
            clones
                .iter()
                .all(|cloned| std::ptr::eq(name.as_os_str(), cloned.as_os_str())),
            "capturing a chosen name must not allocate another native string"
        );
        drop(name);
        assert_eq!(clones[0].display(), "captured-native-name.txt");
    }

    #[cfg(windows)]
    #[test]
    fn ux_d5_shared_name_keeps_unpaired_utf16_units() {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let units = [b'a' as u16, 0xd800, b'b' as u16];
        let name = VfsName::from(OsString::from_wide(&units));
        let clone = name.clone();
        drop(name);
        assert_eq!(clone.as_os_str().encode_wide().collect::<Vec<_>>(), units);
    }

    #[test]
    fn from_str_creates_name() {
        let name = VfsName::from("hello");
        assert_eq!(name.display(), "hello");
    }

    #[test]
    fn from_string_creates_name() {
        let name = VfsName::from("world".to_string());
        assert_eq!(name.display(), "world");
    }

    #[test]
    fn from_osstr_creates_name() {
        let osstr = OsStr::new("test");
        let name = VfsName::from(osstr);
        assert_eq!(name.as_os_str(), osstr);
    }

    #[test]
    fn from_osstring_creates_name() {
        let osstring = OsString::from("test");
        let name = VfsName::from(osstring.clone());
        assert_eq!(name.as_os_str(), osstring.as_os_str());
    }

    #[test]
    fn as_os_str_round_trip() {
        let original = OsStr::new("example");
        let name = VfsName::from(original);
        assert_eq!(name.as_os_str(), original);
    }

    #[test]
    fn display_lossy_utf8() {
        let name = VfsName::from("hello world");
        assert_eq!(name.display(), "hello world");
    }

    #[test]
    fn debug_format() {
        let name = VfsName::from("test");
        let debug_str = format!("{:?}", name);
        assert!(debug_str.contains("VfsName"));
    }

    #[test]
    fn equality() {
        let name1 = VfsName::from("hello");
        let name2 = VfsName::from("hello");
        let name3 = VfsName::from("world");

        assert_eq!(name1, name2);
        assert_ne!(name1, name3);
    }

    #[test]
    fn ordering() {
        let name1 = VfsName::from("a");
        let name2 = VfsName::from("b");

        assert!(name1 < name2);
        assert!(name2 > name1);
        assert!(name1 <= name2);
        assert!(name2 >= name1);
    }

    #[test]
    fn hash_consistency() {
        let name1 = VfsName::from("hello");
        let name2 = VfsName::from("hello");

        let mut hasher1 = std::collections::hash_map::DefaultHasher::new();
        name1.hash(&mut hasher1);
        let hash1 = hasher1.finish();

        let mut hasher2 = std::collections::hash_map::DefaultHasher::new();
        name2.hash(&mut hasher2);
        let hash2 = hasher2.finish();

        assert_eq!(hash1, hash2);
    }

    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// replacing the whole `Hash` impl body with `()` survived, because
    /// `hash_consistency` above only asserts that EQUAL names hash equally —
    /// which a no-op hasher satisfies trivially. What the impl actually
    /// buys is `VfsName` working as a real map key, so that is what is
    /// pinned here: distinct names must land in distinct buckets, and a
    /// `HashMap` keyed by `VfsName` must not collapse them.
    #[test]
    fn distinct_names_hash_differently_and_work_as_map_keys() {
        fn hash_of(name: &VfsName) -> u64 {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            name.hash(&mut hasher);
            hasher.finish()
        }

        let a = VfsName::from("alpha.txt");
        let b = VfsName::from("beta.txt");
        assert_ne!(
            hash_of(&a),
            hash_of(&b),
            "distinct names must not share a hash (the impl must feed the \
             hasher something)"
        );

        let mut map = std::collections::HashMap::new();
        map.insert(a.clone(), 1u32);
        map.insert(b.clone(), 2u32);
        assert_eq!(map.len(), 2);
        assert_eq!(map.get(&a), Some(&1));
        assert_eq!(map.get(&b), Some(&2));
        assert_eq!(map.get(&VfsName::from("gamma.txt")), None);
    }

    // Property test: UTF-8 string round-trip through display().
    proptest! {
        #[test]
        fn utf8_display_round_trip(s in r"[A-Za-z0-9._-]{1,32}") {
            let name = VfsName::from(s.as_str());
            prop_assert_eq!(name.display(), s);
        }
    }

    /// Unix-only test: non-UTF-8 bytes preserve exactly through as_os_str().
    #[test]
    #[cfg(unix)]
    fn unix_non_utf8_round_trip() {
        use std::os::unix::ffi::OsStrExt;

        // Create a non-UTF-8 byte sequence
        let invalid_bytes = [0x48, 0x65, 0xff, 0x6c, 0x6c, 0x6f]; // "He\xffllo"
        let osstr = OsStr::from_bytes(&invalid_bytes);

        let name = VfsName::from(osstr);
        let roundtrip = name.as_os_str();

        assert_eq!(roundtrip.as_bytes(), &invalid_bytes);
    }

    /// Unix-only test: display handles non-UTF-8 with lossy conversion.
    #[test]
    #[cfg(unix)]
    fn unix_non_utf8_lossy_display() {
        use std::os::unix::ffi::OsStrExt;

        let invalid_bytes = [0x48, 0x65, 0xff, 0x6c, 0x6c, 0x6f]; // "He\xffllo"
        let osstr = OsStr::from_bytes(&invalid_bytes);

        let name = VfsName::from(osstr);
        let displayed = name.display();

        // display() should not panic and should contain lossy UTF-8
        assert!(!displayed.is_empty());
    }
}
