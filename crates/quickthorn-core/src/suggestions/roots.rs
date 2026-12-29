//! Exclusion roots captured once, when the suggestions store is attached.
//!
//! A visit compares its path with these strings. It does not read the
//! environment or Quickthorn's data directory again.

use std::path::{Path, PathBuf};

use quickthorn_vfs::VPath;

/// Temp, trash, data, and home paths supplied to [`super::SuggestionsAttachOptions`].
///
/// [`Self::from_process`] is what a frontend passes. Tests pass a fixture.
#[derive(Debug, Clone)]
pub struct SuggestionRoots {
    pub temp: Vec<PathBuf>,
    pub trash: Vec<PathBuf>,
    pub data_dir: PathBuf,
    pub home: PathBuf,
}

impl SuggestionRoots {
    /// Roots from the process environment and Quickthorn's data directory.
    ///
    /// Missing variables are skipped. An empty path is not a root: it would
    /// match every folder.
    pub fn from_process() -> Self {
        let mut temp = vec![std::env::temp_dir()];
        for key in ["TMPDIR", "TMP", "TEMP"] {
            if let Some(path) = env_path(key) {
                temp.push(path);
            }
        }
        for fixed in ["/tmp", "/var/tmp", "/private/tmp", "/private/var/folders"] {
            temp.push(PathBuf::from(fixed));
        }
        if let Some(root) = env_path("SystemRoot").or_else(|| env_path("SYSTEMROOT")) {
            temp.push(root.join("Temp"));
        }
        if let Some(local) = env_path("LOCALAPPDATA") {
            temp.push(local.join("Temp"));
        }

        let home = env_path("HOME")
            .or_else(|| env_path("USERPROFILE"))
            .unwrap_or_default();
        let mut trash = Vec::new();
        if !home.as_os_str().is_empty() {
            trash.push(home.join(".Trash"));
            let xdg =
                env_path("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local").join("share"));
            trash.push(xdg.join("Trash"));
        }
        trash.push(PathBuf::from("/.Trashes"));

        let data_dir = quickthorn_platform::paths::data_dir().unwrap_or_default();
        Self {
            temp,
            trash,
            data_dir,
            home,
        }
    }
}

/// Prefixes compared on the visit path. Built once at attach.
#[derive(Debug, Clone)]
pub(crate) struct CompiledRoots {
    prefixes: Vec<String>,
    /// Expanded `~` for exclusion patterns.
    home: String,
}

impl CompiledRoots {
    pub(crate) fn compile(roots: &SuggestionRoots) -> Self {
        let mut prefixes = Vec::new();
        for path in roots
            .temp
            .iter()
            .chain(roots.trash.iter())
            .chain(std::iter::once(&roots.data_dir))
        {
            if let Some(key) = normalize_os_path(path) {
                prefixes.push(key);
            }
        }
        prefixes.push(fold_key("/.Trashes"));
        Self {
            prefixes,
            home: normalize_os_path(&roots.home).unwrap_or_default(),
        }
    }

    pub(crate) fn home(&self) -> &str {
        &self.home
    }

    pub(crate) fn excludes(&self, segments: &[String]) -> bool {
        let path = display_key(segments);
        self.prefixes.iter().any(|root| under_prefix(&path, root))
    }
}

/// Case folding for exclusion roots and patterns. Windows and macOS fold.
pub fn exclusion_case_folds() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

pub(crate) fn fold_key(value: &str) -> String {
    if exclusion_case_folds() {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

pub(crate) fn normalize_os_path(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let key = match VPath::from_os_path(path) {
        Ok(vpath) => vpath.display(),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    };
    let key = fold_key(&key);
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

pub(crate) fn path_segments(path: &VPath) -> Vec<String> {
    path.segments()
        .iter()
        .map(|segment| fold_key(&segment.display()))
        .collect()
}

fn display_key(segments: &[String]) -> String {
    if segments.is_empty() {
        return "/".to_owned();
    }
    let mut out = String::from("/");
    out.push_str(&segments.join("/"));
    out
}

fn under_prefix(path: &str, root: &str) -> bool {
    if root == "/" {
        return path.starts_with('/');
    }
    path == root || path.starts_with(&format!("{root}/"))
}

/// A recycle bin or per-user trash sits directly under a volume root
/// (Decision 4); the same name deeper in a tree is an ordinary folder.
pub(crate) fn trash_at_volume_root(segments: &[String], volume_root_len: usize) -> bool {
    segments.get(volume_root_len).is_some_and(|segment| {
        let segment = fold_key(segment);
        segment == fold_key("$Recycle.Bin") || trash_uid(&segment)
    })
}

fn trash_uid(segment: &str) -> bool {
    let folded = fold_key(".Trash-");
    let Some(rest) = segment.strip_prefix(folded.as_str()) else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

fn env_path(key: &str) -> Option<PathBuf> {
    let value = std::env::var(key).ok()?;
    if value.is_empty() {
        None
    } else {
        Some(PathBuf::from(value))
    }
}
