//! Virtual path type with parse/display round-trip.

use std::fmt;
use std::path::{Component, Path, Prefix};

use crate::name::VfsName;

/// Error returned when a string cannot be parsed as a [`VPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VPathError {
    message: String,
}

impl VPathError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for VPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for VPathError {}

/// Virtual path that can cross provider boundaries.
///
/// Canonical form is absolute (`/`-rooted), with no empty segments and no
/// trailing slash (except the root path `/`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VPath {
    /// Path segments after the leading `/`. Empty means the root.
    segments: Vec<VfsName>,
}

impl VPath {
    /// The root path (`/`) — empty segment list.
    #[must_use]
    pub fn root() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Parse an absolute virtual path string into a [`VPath`].
    ///
    /// Accepts a leading `/`, collapses duplicate `/`, and strips a trailing
    /// `/` (except for root). Rejects relative paths and empty input.
    pub fn parse(input: &str) -> Result<Self, VPathError> {
        if input.is_empty() {
            return Err(VPathError::new("empty path"));
        }
        if !input.starts_with('/') {
            return Err(VPathError::new("path must be absolute (start with '/')"));
        }

        let segments: Vec<VfsName> = input
            .split('/')
            .filter(|s| !s.is_empty())
            .map(VfsName::from)
            .collect();

        Ok(Self { segments })
    }

    /// Build a [`VPath`] from an absolute OS path, preserving non-UTF-8
    /// segments exactly (see [`VfsName`]).
    ///
    /// Unix absolute paths (`/foo/bar`) split on `/` with each segment kept
    /// as its exact `OsStr` bytes. Windows drive-rooted paths (`C:\foo\bar`)
    /// map the drive letter to an uppercase first segment with no colon
    /// (`/C/foo/bar`); verbatim prefixes (`\\?\C:\`) map the same way. UNC
    /// paths (`\\server\share\...`) and relative/empty paths are rejected
    /// with a typed error.
    pub fn from_os_path(path: &Path) -> Result<Self, VPathError> {
        let mut segments: Vec<VfsName> = Vec::new();
        let mut saw_root = false;

        for component in path.components() {
            match component {
                Component::Prefix(prefix_component) => {
                    segments.push(drive_segment(prefix_component.kind())?);
                }
                Component::RootDir => saw_root = true,
                Component::Normal(os_str) => segments.push(VfsName::from(os_str)),
                Component::CurDir | Component::ParentDir => {
                    return Err(VPathError::new(
                        "from_os_path requires a normalized absolute path (no '.' or '..' components)",
                    ));
                }
            }
        }

        if !saw_root {
            return Err(VPathError::new("from_os_path requires an absolute path"));
        }

        Ok(Self { segments })
    }

    /// Encode an absolute Windows share path for native file transfers.
    /// The reserved prefix cannot be a Windows drive or file component.
    #[cfg(windows)]
    pub fn from_windows_unc(path: &Path) -> Result<Self, VPathError> {
        let mut components = path.components();
        let prefix = match components.next() {
            Some(Component::Prefix(prefix)) if path.is_absolute() => prefix.kind(),
            _ => return Err(VPathError::new("expected an absolute Windows UNC path")),
        };
        let (server, share) = match prefix {
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => (server, share),
            _ => return Err(VPathError::new("expected a Windows UNC share")),
        };
        let mut segments = vec![
            VfsName::from(":unc"),
            VfsName::from(server),
            VfsName::from(share),
        ];
        for component in components {
            match component {
                Component::RootDir => {}
                Component::Normal(name) => segments.push(VfsName::from(name)),
                _ => return Err(VPathError::new("expected a normalized Windows UNC path")),
            }
        }
        let path = Self::from_segments(segments);
        if path.windows_unc_parts().is_none() {
            return Err(VPathError::new("invalid Windows UNC path component"));
        }
        Ok(path)
    }

    #[cfg(windows)]
    pub(crate) fn windows_unc_parts(&self) -> Option<(&[VfsName; 2], &[VfsName])> {
        let (namespace, parts) = self.segments.split_first()?;
        if namespace.as_os_str() != std::ffi::OsStr::new(":unc") {
            return None;
        }
        let (root, relative) = parts.split_first_chunk::<2>()?;
        parts
            .iter()
            .all(|name| {
                !name.as_os_str().is_empty()
                    && crate::local::valid_windows_component(name.as_os_str())
            })
            .then_some((root, relative))
    }

    /// Append one segment to this path.
    pub fn push(&mut self, name: VfsName) {
        self.segments.push(name);
    }

    /// Build a [`VPath`] from an already-split segment list (empty means root).
    ///
    /// No validation beyond taking ownership of the segments: callers are
    /// expected to have derived them from another `VPath` (e.g. a slice of
    /// `segments()`), not from unchecked user input.
    pub fn from_segments(segments: Vec<VfsName>) -> Self {
        Self { segments }
    }

    /// Display this path in canonical absolute form (lossy UTF-8 per segment).
    pub fn display(&self) -> String {
        if self.segments.is_empty() {
            return "/".to_owned();
        }
        let mut out = String::from("/");
        let rendered: Vec<String> = self.segments.iter().map(VfsName::display).collect();
        out.push_str(&rendered.join("/"));
        out
    }

    /// Borrow the path segments (empty for root).
    pub fn segments(&self) -> &[VfsName] {
        &self.segments
    }
}

/// Map a Windows path prefix to its `VPath` drive segment.
///
/// Disk and verbatim-disk prefixes (`C:`, `\\?\C:`) become a single
/// uppercase-letter segment. UNC prefixes are unsupported for now and return
/// a typed error (documented as such until a later phase).
fn drive_segment(prefix: Prefix<'_>) -> Result<VfsName, VPathError> {
    match prefix {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let upper = (letter as char).to_ascii_uppercase();
            Ok(VfsName::from(upper.to_string()))
        }
        _ => Err(VPathError::new(
            "unsupported path prefix (UNC paths are not yet supported by from_os_path)",
        )),
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display())
    }
}

/// Lexical path from the link parent. Do not canonicalize intermediate links.
pub fn relative_link_text(link: &VPath, source: &VPath) -> crate::Result<String> {
    let invalid = || crate::VfsError::InvalidInput {
        message: "Cannot express this relative target. Choose an absolute symbolic link.".into(),
    };
    let (_, parent) = link.segments().split_last().ok_or_else(invalid)?;
    let target = source.segments();
    let shared = parent
        .iter()
        .zip(target)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts = vec![".."; parent.len() - shared];
    for segment in &target[shared..] {
        parts.push(segment.as_os_str().to_str().ok_or_else(invalid)?);
    }
    if parts.is_empty() {
        return Ok(".".into());
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn parse_root() {
        let p = VPath::parse("/").expect("root");
        assert_eq!(p.display(), "/");
        assert!(p.segments().is_empty());
    }

    #[test]
    fn parse_nested_and_display() {
        let p = VPath::parse("/home/irena/backup.zip/photos").expect("path");
        assert_eq!(p.display(), "/home/irena/backup.zip/photos");
        assert_eq!(
            p.segments(),
            &[
                VfsName::from("home"),
                VfsName::from("irena"),
                VfsName::from("backup.zip"),
                VfsName::from("photos"),
            ]
        );
    }

    #[test]
    fn trailing_slash_normalizes() {
        let p = VPath::parse("/foo/bar/").expect("path");
        assert_eq!(p.display(), "/foo/bar");
    }

    #[test]
    fn reject_relative() {
        assert!(VPath::parse("foo/bar").is_err());
    }

    #[test]
    fn reject_empty() {
        assert!(VPath::parse("").is_err());
    }

    #[test]
    fn push_appends_segment() {
        let mut p = VPath::parse("/foo").expect("path");
        p.push(VfsName::from("bar"));
        assert_eq!(p.display(), "/foo/bar");
    }

    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4): both
    /// `Display` impls in this module could be replaced by a no-op that
    /// renders the empty string without any test noticing. They are not
    /// cosmetic: `quickthorn_core::dispatch` renders a tab's `VPath` via
    /// `display()` onto the wire for `Query::Workspace`'s `TabSnapshot.path`
    /// (and `Query::ListWindow`'s session-path plumbing before it), and
    /// `VPathError`'s message is the entire payload of a parse failure —
    /// §8.5 requires an error to say what failed and why.
    #[test]
    fn display_impls_render_the_same_text_the_accessors_return() {
        for input in ["/", "/foo", "/home/irena/backup.zip/photos"] {
            let p = VPath::parse(input).expect("path");
            assert_eq!(
                format!("{p}"),
                input,
                "Display must render the canonical form"
            );
            assert_eq!(
                p.to_string(),
                p.display(),
                "Display must agree with display()"
            );
        }

        let err = VPath::parse("relative/path").expect_err("must reject a relative path");
        let rendered = err.to_string();
        assert!(
            rendered.contains("absolute"),
            "a parse error must carry an actionable message, got {rendered:?}"
        );

        let empty = VPath::parse("").expect_err("must reject an empty path");
        assert_eq!(empty.to_string(), "empty path");
    }

    #[test]
    fn from_os_path_rejects_relative() {
        assert!(VPath::from_os_path(Path::new("foo/bar")).is_err());
    }

    #[test]
    fn from_os_path_rejects_empty() {
        assert!(VPath::from_os_path(Path::new("")).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn from_os_path_unix_absolute() {
        let p = VPath::from_os_path(Path::new("/home/irena/docs")).expect("absolute path");
        assert_eq!(p.display(), "/home/irena/docs");
    }

    #[test]
    #[cfg(unix)]
    fn unix_non_utf8_from_os_path_preserves_bytes() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        // "/He\xffllo" as raw bytes: a root plus one non-UTF-8 segment.
        let mut bytes = vec![b'/'];
        bytes.extend_from_slice(&[0x48, 0x65, 0xff, 0x6c, 0x6c, 0x6f]);
        let os_str = OsStr::from_bytes(&bytes);
        let path = Path::new(os_str);

        let vpath = VPath::from_os_path(path).expect("absolute unix path");
        assert_eq!(vpath.segments().len(), 1);
        assert_eq!(
            vpath.segments()[0].as_os_str().as_bytes(),
            &[0x48, 0x65, 0xff, 0x6c, 0x6c, 0x6f]
        );
    }

    #[test]
    fn drive_segment_maps_disk_prefix_to_uppercase_segment() {
        let seg = drive_segment(Prefix::Disk(b'c')).expect("disk prefix");
        assert_eq!(seg, VfsName::from("C"));
    }

    #[test]
    fn drive_segment_rejects_unc_prefix() {
        use std::ffi::OsStr;
        let unc = Prefix::UNC(OsStr::new("server"), OsStr::new("share"));
        assert!(drive_segment(unc).is_err());
    }

    #[test]
    #[cfg(windows)]
    fn windows_drive_prefix_maps_to_segment() {
        let p = VPath::from_os_path(Path::new(r"C:\foo\bar")).expect("windows path");
        assert_eq!(p.display(), "/C/foo/bar");
    }

    #[test]
    #[cfg(windows)]
    fn windows_verbatim_prefix_matches_non_verbatim() {
        let verbatim = VPath::from_os_path(Path::new(r"\\?\C:\foo")).expect("verbatim path");
        let plain = VPath::from_os_path(Path::new(r"C:\foo")).expect("plain path");
        assert_eq!(verbatim, plain);
    }

    #[test]
    #[cfg(windows)]
    fn windows_unc_path_rejected() {
        assert!(VPath::from_os_path(Path::new(r"\\server\share\foo")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_unc_transfer_paths_preserve_the_share_and_member() {
        let expected = VPath::parse("/:unc/Server/Share/archive test.zip").unwrap();
        for spelling in [
            r"\\Server\Share\archive test.zip",
            r"\\?\UNC\Server\Share\archive test.zip",
        ] {
            assert_eq!(
                VPath::from_windows_unc(Path::new(spelling)).unwrap(),
                expected
            );
        }
    }

    /// Strategy for valid [`VPath`] values used in the round-trip property.
    fn arb_vpath() -> impl Strategy<Value = VPath> {
        prop::collection::vec(
            prop::string::string_regex("[A-Za-z0-9._-]{1,16}").expect("segment regex"),
            0..8,
        )
        .prop_map(|segments| VPath {
            segments: segments.into_iter().map(VfsName::from).collect(),
        })
    }

    proptest! {
        #[test]
        fn parse_display_round_trip(p in arb_vpath()) {
            let displayed = p.display();
            let parsed = VPath::parse(&displayed).expect("display must be parseable");
            prop_assert_eq!(parsed, p);
        }
    }
}
