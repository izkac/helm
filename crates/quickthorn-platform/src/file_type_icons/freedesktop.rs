//! Freedesktop icon-theme lookup, in Rust rather than over `gtk::IconTheme`.
//!
//! **Why not GTK.** The measured 0.18 bindings put `assert_initialized_main_thread!()`
//! on `IconTheme::new`, `IconTheme::default` and `IconTheme::for_screen`, so
//! every entry point panics unless `gtk::init` has already run *and* the call is
//! on the main thread. GTK3's icon theme is not thread-safe either, and Quickthorn's
//! desktop shell runs the GTK main loop on the main thread while Tauri commands
//! run on worker threads. A themed-icon service callable only from the UI
//! thread is not the service this change needs, and calling it from a worker
//! anyway would race the running main loop.
//!
//! The Icon Theme Specification is small and stable, so the lookup lives here.
//! That also makes every rule — inheritance, size buckets, scalable preference —
//! testable on any host against a synthetic theme, instead of only wherever a
//! real desktop happens to be installed.
//!
//! Nothing in this module touches the file an icon depicts. It reads
//! `index.theme` files and icon files under the XDG icon search path, nothing
//! else.

// Compiled on every host so the specification's rules stay testable anywhere,
// but only the Linux adapter consumes the whole surface.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
};

use super::IconFormat;

/// The theme every other theme falls back to, per the specification.
pub(crate) const HICOLOR: &str = "hicolor";

/// How many theme directories one index will load.
///
/// Inheritance is a graph, not a list, and a hand-edited `index.theme` can name
/// a cycle. Sixteen is far beyond any real chain (`Mint-Y-Sand` on the
/// development host is four deep) and makes a malformed theme cost a bounded
/// number of directory reads rather than an unbounded walk.
const MAX_THEME_DIRS: usize = 16;

/// Largest icon file Quickthorn will read into memory.
///
/// The largest single mimetype icon measured across the themes installed on the
/// development host is 28 kB (Yaru, 256 px PNG). Half a mebibyte is two orders
/// of magnitude of headroom, and still refuses a pathological or hostile file
/// before it is read.
const MAX_ICON_FILE_BYTES: u64 = 512 * 1024;

/// Extensions Quickthorn can hand to a webview, best first. XPM is deliberately
/// absent: a browser cannot render it, so treating it as an answer would put a
/// blank where bundled artwork belongs.
const EXTENSIONS: [(&str, IconFormat); 2] = [("svg", IconFormat::Svg), ("png", IconFormat::Png)];

/// How a theme subdirectory decides which sizes it serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizeRule {
    Fixed,
    Scalable,
    Threshold,
}

/// One `Directories=` entry of a theme, with its parsed size metadata.
#[derive(Debug, Clone)]
struct SubDir {
    relative: String,
    size: u32,
    scale: u32,
    min: u32,
    max: u32,
    rule: SizeRule,
    threshold: u32,
}

impl SubDir {
    /// The specification's `DirectoryMatchesSize`.
    fn matches(&self, size: u32) -> bool {
        match self.rule {
            SizeRule::Fixed => self.size == size,
            SizeRule::Scalable => self.min <= size && size <= self.max,
            SizeRule::Threshold => {
                self.size.saturating_sub(self.threshold) <= size
                    && size <= self.size.saturating_add(self.threshold)
            }
        }
    }

    /// The specification's `DirectorySizeDistance`.
    fn distance(&self, size: u32) -> u32 {
        match self.rule {
            SizeRule::Fixed => self.size.abs_diff(size),
            SizeRule::Scalable => self
                .min
                .saturating_sub(size)
                .max(size.saturating_sub(self.max)),
            SizeRule::Threshold => {
                let low = self.size.saturating_sub(self.threshold);
                let high = self.size.saturating_add(self.threshold);
                low.saturating_sub(size).max(size.saturating_sub(high))
            }
        }
    }
}

/// One theme directory on disk — a theme name resolved under one search root.
#[derive(Debug)]
struct ThemeDir {
    root: PathBuf,
    subdirs: Vec<SubDir>,
}

/// A themed icon that was found and read.
#[derive(Debug, Clone)]
pub(crate) struct ThemeHit {
    /// The themed name that answered, e.g. `application-zip`.
    pub(crate) icon_name: String,
    /// How `data` is encoded.
    pub(crate) format: IconFormat,
    /// The icon file's bytes.
    pub(crate) data: Vec<u8>,
}

/// A theme and its inheritance chain, loaded once and then read many times.
#[derive(Debug)]
pub(crate) struct IconThemeIndex {
    name: String,
    themes: Vec<ThemeDir>,
    roots: Vec<PathBuf>,
}

impl IconThemeIndex {
    /// Load `theme` and everything it inherits from, under `roots`.
    ///
    /// Reads `index.theme` files only. A theme name that is not installed
    /// contributes nothing rather than failing the load, which is how a stale
    /// `Inherits=` entry degrades instead of breaking every lookup.
    pub(crate) fn load(roots: &[PathBuf], theme: &str) -> Self {
        let mut themes = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut pending: VecDeque<String> = VecDeque::new();
        pending.push_back(theme.to_string());
        let mut hicolor_queued = theme == HICOLOR;

        loop {
            let Some(name) = pending.pop_front() else {
                if hicolor_queued {
                    break;
                }
                // hicolor is the last resort, so it is queued only once every
                // named ancestor has been walked.
                hicolor_queued = true;
                pending.push_back(HICOLOR.to_string());
                continue;
            };
            if name.is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            if themes.len() >= MAX_THEME_DIRS {
                break;
            }
            for root in roots {
                let dir = root.join(&name);
                let Ok(text) = std::fs::read_to_string(dir.join("index.theme")) else {
                    continue;
                };
                let sections = parse_ini(&text);
                for parent in inherits_of(&sections) {
                    pending.push_back(parent);
                }
                themes.push(ThemeDir {
                    root: dir,
                    subdirs: subdirs_of(&sections),
                });
            }
        }

        Self {
            name: theme.to_string(),
            themes,
            roots: roots.to_vec(),
        }
    }

    /// The theme name this index was asked for.
    pub(crate) fn theme_name(&self) -> &str {
        &self.name
    }

    /// True when no `index.theme` was found anywhere on the search path — the
    /// environment has no usable icon theme at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.themes.is_empty()
    }

    /// Find the first of `names` any theme in the chain can answer, and read it.
    ///
    /// Themes are the outer loop and names the inner one, so a nearer theme's
    /// answer for a later name still beats a distant theme's answer for the
    /// first — the same order GTK uses.
    pub(crate) fn read(&self, names: &[String], size: u32) -> Option<ThemeHit> {
        let (path, icon_name, format) = self.lookup(names, size)?;
        let readable = std::fs::metadata(&path)
            .map(|meta| meta.len() <= MAX_ICON_FILE_BYTES)
            .unwrap_or(false);
        if !readable {
            return None;
        }
        let data = std::fs::read(&path).ok()?;
        if data.is_empty() {
            return None;
        }
        Some(ThemeHit {
            icon_name,
            format,
            data,
        })
    }

    fn lookup(&self, names: &[String], size: u32) -> Option<(PathBuf, String, IconFormat)> {
        for theme in &self.themes {
            for name in names {
                if let Some((path, format)) = best_in_theme(theme, name, size) {
                    return Some((path, name.clone(), format));
                }
            }
        }
        // The specification's unthemed fallback: bare files directly under a
        // search root, which is how `/usr/share/pixmaps` still works.
        for root in &self.roots {
            for name in names {
                for (extension, format) in EXTENSIONS {
                    let candidate = root.join(format!("{name}.{extension}"));
                    if candidate.is_file() {
                        return Some((candidate, name.clone(), format));
                    }
                }
            }
        }
        None
    }
}

/// The best file for one name inside one theme directory.
///
/// Two passes, per the Icon Theme Specification's `LookupIcon`. Both passes
/// share `best_by_distance`'s ranking rule: format rank is compared before
/// distance, so it dominates unconditionally — an SVG at any distance beats
/// a PNG at any distance, because scalable artwork rescales cleanly to
/// whatever size is requested while a raster bucket does not. The first pass
/// considers only subdirectories whose `DirectoryMatchesSize` holds; every
/// match there has distance zero, so plain format rank alone decides among
/// them. If nothing matched exactly, a second pass walks every subdirectory
/// in the theme regardless of `DirectoryMatchesSize`, ranked the same way —
/// by `(format rank, DirectorySizeDistance)`, not by distance alone. Without
/// this second pass, a theme whose directories are all `Type=Fixed`
/// (Papirus, on this host) answers `None` for every size that is not exactly
/// one of its buckets.
fn best_in_theme(theme: &ThemeDir, name: &str, size: u32) -> Option<(PathBuf, IconFormat)> {
    if let Some(hit) = best_by_distance(theme, name, |subdir| subdir.matches(size).then_some(0)) {
        return Some(hit);
    }
    best_by_distance(theme, name, |subdir| Some(subdir.distance(size)))
}

/// One lookup pass over every subdirectory in `theme`, scoring candidates by
/// `(extension rank, distance)` and keeping the smallest tuple. Rank is
/// compared first, so it dominates unconditionally: any SVG candidate beats
/// any PNG candidate no matter how much farther the SVG's bucket is from the
/// requested size, and `distance` only chooses between candidates that
/// already tie on rank. `distance_of` decides both which subdirectories are
/// considered at all (`None` skips them) and how they are ranked against
/// each other, so the exact-match pass and the closest-size fallback pass
/// share this one ranking rule.
fn best_by_distance(
    theme: &ThemeDir,
    name: &str,
    distance_of: impl Fn(&SubDir) -> Option<u32>,
) -> Option<(PathBuf, IconFormat)> {
    let mut best: Option<(u32, u32, PathBuf, IconFormat)> = None;
    for subdir in &theme.subdirs {
        if subdir.scale != 1 {
            continue;
        }
        let Some(distance) = distance_of(subdir) else {
            continue;
        };
        for (rank, (extension, format)) in EXTENSIONS.iter().enumerate() {
            let candidate = theme
                .root
                .join(&subdir.relative)
                .join(format!("{name}.{extension}"));
            if !candidate.is_file() {
                continue;
            }
            let rank = u32::try_from(rank).unwrap_or(u32::MAX);
            let score = (rank, distance);
            let better = best
                .as_ref()
                .is_none_or(|(best_rank, best_distance, _, _)| {
                    score < (*best_rank, *best_distance)
                });
            if better {
                best = Some((score.0, score.1, candidate, *format));
            }
        }
    }
    best.map(|(_, _, path, format)| (path, format))
}

/// The XDG icon search path, in the order the specification gives.
pub(crate) fn search_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let data_home = non_empty_var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    if let Some(data_home) = data_home {
        roots.push(data_home.join("icons"));
    }
    if let Some(home) = home {
        roots.push(home.join(".icons"));
    }
    let data_dirs =
        non_empty_var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    for dir in data_dirs.split(':').filter(|part| !part.is_empty()) {
        roots.push(Path::new(dir).join("icons"));
    }
    roots.push(PathBuf::from("/usr/share/pixmaps"));

    let mut seen = HashSet::new();
    roots.retain(|root| seen.insert(root.clone()));
    roots
}

fn non_empty_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

// ---- a very small `.theme` / `.ini` reader ---------------------------------

type Section = (String, Vec<(String, String)>);

/// Sections in file order. Keys keep their case; `#` starts a comment.
fn parse_ini(text: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            sections.push((header.trim().to_string(), Vec::new()));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some((_, entries)) = sections.last_mut() {
            entries.push((key.trim().to_string(), value.trim().to_string()));
        }
    }
    sections
}

fn value_of<'a>(sections: &'a [Section], section: &str, key: &str) -> Option<&'a str> {
    sections
        .iter()
        .find(|(name, _)| name == section)
        .and_then(|(_, entries)| {
            entries
                .iter()
                .find(|(entry, _)| entry == key)
                .map(|(_, value)| value.as_str())
        })
}

fn inherits_of(sections: &[Section]) -> Vec<String> {
    value_of(sections, "Icon Theme", "Inherits")
        .unwrap_or_default()
        .split(',')
        .map(|part| part.trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn subdirs_of(sections: &[Section]) -> Vec<SubDir> {
    let mut listed: Vec<String> = Vec::new();
    for key in ["Directories", "ScaledDirectories"] {
        for part in value_of(sections, "Icon Theme", key)
            .unwrap_or_default()
            .split(',')
        {
            let part = part.trim();
            if !part.is_empty() && !listed.iter().any(|seen| seen == part) {
                listed.push(part.to_string());
            }
        }
    }
    listed
        .into_iter()
        .filter_map(|relative| subdir_of(sections, relative))
        .collect()
}

fn subdir_of(sections: &[Section], relative: String) -> Option<SubDir> {
    sections.iter().find(|(name, _)| name == &relative)?;
    let number =
        |key: &str| -> Option<u32> { value_of(sections, relative.as_str(), key)?.parse().ok() };
    let size = number("Size").unwrap_or(0);
    let rule = match value_of(sections, relative.as_str(), "Type") {
        Some("Fixed") => SizeRule::Fixed,
        Some("Scalable") => SizeRule::Scalable,
        // The specification's default when `Type` is absent or unrecognised.
        _ => SizeRule::Threshold,
    };
    let subdir = SubDir {
        size,
        scale: number("Scale").unwrap_or(1),
        min: number("MinSize").unwrap_or(size),
        max: number("MaxSize").unwrap_or(size),
        rule,
        threshold: number("Threshold").unwrap_or(2),
        relative: String::new(),
    };
    Some(SubDir { relative, ..subdir })
}
