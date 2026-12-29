//! Workspace session store (versioned TOML under the platform data dir).
//!
//! Persists dual-pane layout across restarts: active side, per-pane tabs,
//! cursor/selection basenames, and directory history. The schema lives
//! here, next to the loader. A missing file is NOT an error — it yields
//! [`Session::default`]. Malformed TOML, an unknown `version`, or a field
//! of the wrong type fails fast naming the offending key; fields that are
//! absent take their defaults. A file with no `version` key is legacy v1.
//! Version 2 uses typed routes (see `session_routes.rs`). First conversion
//! retains the original bytes in `session.toml.v1.bak`; saves refuse corrupt
//! or unsupported stores. See `../examples/session-v2.example.toml`.
//!
//! # Schema (v1)
//! ```toml
//! version = 1
//! active_side = "left"       # left | right
//!
//! [left]
//! active_tab = 0
//!
//! [[left.tabs]]
//! path = "/"                 # VPath string form (root displays as "/")
//! # cursor_name = "readme.md"  # optional basename
//! selected_names = []
//! history_back = []
//! history_forward = []
//! sort_key = "name"          # name | ext | size | mtime — additive, optional on read
//! sort_direction = "asc"     # asc | desc — additive, optional on read
//! show_hidden = false        # additive, optional on read
//!
//! [right]
//! active_tab = 0
//!
//! [[right.tabs]]
//! path = "/"
//! selected_names = []
//! history_back = []
//! history_forward = []
//! sort_key = "name"
//! sort_direction = "asc"
//! show_hidden = false
//! ```
//!
//! Default path: [`default_path`] (`data_dir()/session.toml` — the same
//! root `settings.toml` / `connections.toml` use). Tests and callers may
//! inject any path via [`SessionStore::at`]. Saves are atomic: temp file +
//! rename, so a crash mid-save leaves the old complete file or the new
//! one, never a partial.
//!
//! Cursor and selection are stored as **basenames**, not `EntryId`s —
//! entry ids do not survive re-enumeration. Filter is not part of v1.
//! `sort_key`/`sort_direction`/`show_hidden` were added additively (still
//! v1 — an old file without them parses fine, those tabs take the table's
//! own defaults) so a restored tab has something to restore its view
//! *from*, matching what `[panel]` in `settings.toml` already persists for
//! newly created tabs.

#[path = "session_routes.rs"]
mod routes;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::command::PaneSide;

/// Latest readable and writable schema.
pub const SCHEMA_VERSION: u32 = 2;
const LEGACY_SCHEMA_VERSION: u32 = 1;

/// Default tab path when a session file is missing or a tab path field is
/// absent — VPath root display form (`"/"`), not the empty string (which
/// [`quickthorn_vfs::VPath::parse`] rejects).
pub const DEFAULT_TAB_PATH: &str = "/";

/// Errors from the session store — fallible paths never panic.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The file isn't valid TOML for the session schema, or a field has
    /// the wrong type — the parse detail names the offending key.
    #[error("session file `{path}` could not be parsed: {reason}")]
    Syntax {
        /// The file that failed to parse.
        path: String,
        /// Human-readable parse detail (names the offending key/line).
        reason: String,
    },
    /// The file declares a schema version this build doesn't understand.
    #[error(
        "session file declares unsupported version {found} (this build supports version {supported})"
    )]
    UnsupportedVersion {
        /// The version read from the file.
        found: u64,
        /// The version this build supports ([`SCHEMA_VERSION`]).
        supported: u32,
    },
    /// `active_side` names a value outside the schema's set.
    #[error("invalid active_side `{side}` (expected left | right)")]
    UnknownActiveSide {
        /// The unrecognized side string from the file.
        side: String,
    },
    /// Reading or writing the session file (or resolving its default path)
    /// failed for an I/O reason other than "file missing" on load.
    #[error("session store I/O error at `{path}`: {reason}")]
    Io {
        /// The path that failed.
        path: String,
        /// Human-readable I/O detail.
        reason: String,
    },
}

/// One persisted tab within a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSession {
    /// Directory path in VPath string form.
    pub route: quickthorn_api::PaneRoute,
    /// Cursor basename within the listing, if any.
    pub cursor_name: Option<String>,
    /// Selected entry basenames.
    pub selected_names: Vec<String>,
    /// Paths behind the current directory in history (oldest → newest).
    pub history_back: Vec<quickthorn_api::PaneRoute>,
    /// Paths ahead of the current directory in history (nearest → farthest).
    pub history_forward: Vec<quickthorn_api::PaneRoute>,
    /// Sort key in effect for this tab when captured; table default (`Name`)
    /// for a tab that never had its sort changed, or for a session file
    /// written before this field existed (additive per ADR-0047). Reuses
    /// `quickthorn_api`'s wire enum rather than a fourth parallel sort type — see
    /// `PanelSettings::sort_key`'s doc comment for why `crate::listing`'s
    /// engine-internal enum is not used here either.
    pub sort_key: quickthorn_api::SortKey,
    /// Sort direction in effect for this tab when captured — see
    /// [`Self::sort_key`]; table default `Asc`.
    pub sort_direction: quickthorn_api::SortDirection,
    /// Whether hidden entries were shown in this tab when captured; `false`
    /// (table default) for a session file written before this field existed.
    pub show_hidden: bool,
}

impl Default for TabSession {
    fn default() -> Self {
        Self {
            route: quickthorn_api::PaneRoute::file(DEFAULT_TAB_PATH),
            cursor_name: None,
            selected_names: Vec::new(),
            history_back: Vec::new(),
            history_forward: Vec::new(),
            sort_key: quickthorn_api::SortKey::Name,
            sort_direction: quickthorn_api::SortDirection::Asc,
            show_hidden: false,
        }
    }
}

/// One pane's ordered tabs and active-tab index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneSession {
    /// Index into [`Self::tabs`] for the active tab.
    pub active_tab: usize,
    /// Ordered tab strip (at least one tab in a well-formed default).
    pub tabs: Vec<TabSession>,
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            active_tab: 0,
            tabs: vec![TabSession::default()],
        }
    }
}

/// Typed workspace session snapshot, shared by legacy reads and v2 encoding.
/// The store owns schema versions; they are not workspace runtime state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Which pane holds keyboard focus.
    pub active_side: PaneSide,
    /// Quick-view enablement (Ctrl+Q). Optional in the file: absent —
    /// every file written before the field existed — means disabled, and
    /// disabled sessions omit it so their files stay byte-identical.
    pub quick_view_enabled: bool,
    /// Left pane tabs / active index.
    pub left: PaneSession,
    /// Right pane tabs / active index.
    pub right: PaneSession,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession::default(),
            right: PaneSession::default(),
        }
    }
}

/// Durable TOML store for [`Session`].
#[derive(Debug, Clone)]
pub struct SessionStore {
    path: PathBuf,
}

/// Default on-disk path: `<data_dir>/session.toml`.
pub fn default_path() -> Result<PathBuf, SessionError> {
    let dir = quickthorn_platform::paths::data_dir().map_err(|e| SessionError::Io {
        path: "<platform data dir>".to_owned(),
        reason: e.to_string(),
    })?;
    Ok(dir.join("session.toml"))
}

impl SessionStore {
    /// Store backed by an injectable path (tests, custom locations).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Store at [`default_path`].
    pub fn open_default() -> Result<Self, SessionError> {
        Ok(Self::at(default_path()?))
    }

    /// Path this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load session. A missing file yields [`Session::default`]; a
    /// malformed or wrong-version file fails fast.
    pub fn load(&self) -> Result<Session, SessionError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Session::default());
            }
            Err(e) => {
                return Err(SessionError::Io {
                    path: self.path.display().to_string(),
                    reason: e.to_string(),
                });
            }
        };
        parse_session_toml(&self.path, &raw)
    }

    /// Persist session atomically: write a temp file next to the target,
    /// then rename it over. A crash mid-save leaves the old complete file
    /// or the new one, never a partial.
    pub fn save(&self, session: &Session) -> Result<(), SessionError> {
        let body = self.encode_v2(session)?;
        // Validate the entire current document before touching any disk state.
        let legacy = match std::fs::read_to_string(&self.path) {
            Ok(source) => {
                parse_session_toml(&self.path, &source)?;
                let value: toml::Value =
                    toml::from_str(&source).map_err(|e| SessionError::Syntax {
                        path: self.path.display().to_string(),
                        reason: e.to_string(),
                    })?;
                (value
                    .get("version")
                    .and_then(toml::Value::as_integer)
                    .unwrap_or(1)
                    == 1)
                    .then_some(source)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(io_error(&self.path, e)),
        };
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
            }
        }
        let tmp = self.temp_path();
        write_synced(&tmp, body.as_bytes())?;
        if let Some(source) = legacy {
            self.ensure_legacy_backup(source.as_bytes())?;
        }
        std::fs::rename(&tmp, &self.path).map_err(|e| io_error(&self.path, e))
    }

    // Publish only a complete backup, without replacing an existing backup.
    // A matching backup means an earlier attempt reached publication and can retry.
    fn ensure_legacy_backup(&self, source: &[u8]) -> Result<(), SessionError> {
        let backup = self.path.with_file_name(format!(
            "{}.v1.bak",
            self.path.file_name().unwrap_or_default().to_string_lossy()
        ));
        match std::fs::read(&backup) {
            Ok(existing) if existing == source => return Ok(()),
            Ok(_) => return Err(SessionError::Io {
                path: backup.display().to_string(),
                reason: "pre-migration backup differs from current legacy session; preserve or relocate it before retrying".into(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_error(&backup, e)),
        }
        let tmp = Self::at(&backup).temp_path();
        write_synced(&tmp, source)?;
        std::fs::hard_link(&tmp, &backup).map_err(|e| io_error(&backup, e))?;
        std::fs::remove_file(&tmp).map_err(|e| io_error(&tmp, e))
    }

    /// Temp sibling the atomic save writes before renaming over the target.
    fn temp_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".tmp");
        self.path.with_file_name(name)
    }
}

fn io_error(path: &Path, error: std::io::Error) -> SessionError {
    SessionError::Io {
        path: path.display().to_string(),
        reason: error.to_string(),
    }
}

fn write_synced(path: &Path, body: &[u8]) -> Result<(), SessionError> {
    use std::io::Write;
    let mut file = std::fs::File::create(path).map_err(|e| io_error(path, e))?;
    file.write_all(body).map_err(|e| io_error(path, e))?;
    file.sync_all().map_err(|e| io_error(path, e))
}

fn active_side_str(side: PaneSide) -> &'static str {
    match side {
        PaneSide::Left => "left",
        PaneSide::Right => "right",
    }
}

fn parse_active_side(raw: &str) -> Result<PaneSide, SessionError> {
    match raw {
        "left" => Ok(PaneSide::Left),
        "right" => Ok(PaneSide::Right),
        other => Err(SessionError::UnknownActiveSide {
            side: other.to_owned(),
        }),
    }
}

#[derive(Debug, Deserialize)]
struct RawSessionDoc {
    #[serde(default = "default_version")]
    version: u64,
    #[serde(default)]
    active_side: Option<String>,
    #[serde(default)]
    quick_view_enabled: Option<bool>,
    #[serde(default)]
    left: RawPaneSession,
    #[serde(default)]
    right: RawPaneSession,
}

fn default_version() -> u64 {
    u64::from(LEGACY_SCHEMA_VERSION)
}

#[derive(Debug, Default, Deserialize)]
struct RawPaneSession {
    #[serde(default)]
    active_tab: Option<u64>,
    #[serde(default)]
    tabs: Option<Vec<RawTabSession>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTabSession {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    cursor_name: Option<String>,
    #[serde(default)]
    selected_names: Option<Vec<String>>,
    #[serde(default)]
    history_back: Option<Vec<String>>,
    #[serde(default)]
    history_forward: Option<Vec<String>>,
    #[serde(default)]
    sort_key: Option<String>,
    #[serde(default)]
    sort_direction: Option<String>,
    #[serde(default)]
    show_hidden: Option<bool>,
}

/// TOML form of a persisted tab's sort key — lowercase, matching
/// `settings.rs`'s `parse_sort_key`/`sort_key_as_str` spelling for the same
/// `quickthorn_api::SortKey` (its wire form is the plain PascalCase variant name;
/// every TOML file in this schema family uses lowercase instead). An
/// unrecognized string falls back to the table default (`Name`) rather than
/// failing the whole session load — this is a per-tab view preference, not
/// structural session data, so a stale/hand-edited value degrades quietly.
fn parse_tab_sort_key(raw: &str) -> Option<quickthorn_api::SortKey> {
    match raw {
        "name" => Some(quickthorn_api::SortKey::Name),
        "ext" => Some(quickthorn_api::SortKey::Ext),
        "size" => Some(quickthorn_api::SortKey::Size),
        "mtime" => Some(quickthorn_api::SortKey::Mtime),
        _ => None,
    }
}

fn tab_sort_key_as_str(key: quickthorn_api::SortKey) -> &'static str {
    match key {
        quickthorn_api::SortKey::Name => "name",
        quickthorn_api::SortKey::Ext => "ext",
        quickthorn_api::SortKey::Size => "size",
        quickthorn_api::SortKey::Mtime => "mtime",
    }
}

/// TOML form of a persisted tab's sort direction — see [`parse_tab_sort_key`].
fn parse_tab_sort_direction(raw: &str) -> Option<quickthorn_api::SortDirection> {
    match raw {
        "asc" => Some(quickthorn_api::SortDirection::Asc),
        "desc" => Some(quickthorn_api::SortDirection::Desc),
        _ => None,
    }
}

fn tab_sort_direction_as_str(direction: quickthorn_api::SortDirection) -> &'static str {
    match direction {
        quickthorn_api::SortDirection::Asc => "asc",
        quickthorn_api::SortDirection::Desc => "desc",
    }
}

fn parse_session_toml(path: &Path, source: &str) -> Result<Session, SessionError> {
    let version: toml::Value = toml::from_str(source).map_err(|e| SessionError::Syntax {
        path: path.display().to_string(),
        reason: e.to_string(),
    })?;
    if version.get("version").and_then(toml::Value::as_integer) == Some(2) {
        return routes::decode(path, source);
    }
    let doc: RawSessionDoc = toml::from_str(source).map_err(|e| SessionError::Syntax {
        path: path.display().to_string(),
        reason: e.to_string(),
    })?;

    if doc.version != u64::from(LEGACY_SCHEMA_VERSION) {
        return Err(SessionError::UnsupportedVersion {
            found: doc.version,
            supported: SCHEMA_VERSION,
        });
    }

    let active_side = match doc.active_side {
        Some(raw) => parse_active_side(&raw)?,
        None => PaneSide::Left,
    };

    Ok(Session {
        active_side,
        quick_view_enabled: doc.quick_view_enabled.unwrap_or(false),
        left: parse_pane(doc.left),
        right: parse_pane(doc.right),
    })
}

fn parse_pane(raw: RawPaneSession) -> PaneSession {
    let tabs = match raw.tabs {
        Some(tabs) if !tabs.is_empty() => tabs.into_iter().map(parse_tab).collect(),
        _ => vec![TabSession::default()],
    };
    let active_tab = raw.active_tab.unwrap_or(0) as usize;
    let active_tab = if active_tab >= tabs.len() {
        0
    } else {
        active_tab
    };
    PaneSession { active_tab, tabs }
}

fn parse_tab(raw: RawTabSession) -> TabSession {
    TabSession {
        route: quickthorn_api::PaneRoute::file(
            raw.path
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| DEFAULT_TAB_PATH.to_owned()),
        ),
        cursor_name: raw.cursor_name.filter(|n| !n.is_empty()),
        selected_names: raw.selected_names.unwrap_or_default(),
        history_back: routes::bounded(
            raw.history_back
                .unwrap_or_default()
                .into_iter()
                .map(quickthorn_api::PaneRoute::file)
                .collect(),
        ),
        history_forward: routes::bounded(
            raw.history_forward
                .unwrap_or_default()
                .into_iter()
                .map(quickthorn_api::PaneRoute::file)
                .collect(),
        ),
        sort_key: raw
            .sort_key
            .as_deref()
            .and_then(parse_tab_sort_key)
            .unwrap_or(quickthorn_api::SortKey::Name),
        sort_direction: raw
            .sort_direction
            .as_deref()
            .and_then(parse_tab_sort_direction)
            .unwrap_or(quickthorn_api::SortDirection::Asc),
        show_hidden: raw.show_hidden.unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_loads_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        let session = store.load().expect("missing file yields defaults");
        assert_eq!(session, Session::default());
        assert_eq!(session.active_side, PaneSide::Left);
        assert_eq!(session.left.tabs.len(), 1);
        assert_eq!(session.right.tabs.len(), 1);
        assert_eq!(session.left.active_tab, 0);
        assert_eq!(session.right.active_tab, 0);
        assert_eq!(
            session.left.tabs[0]
                .route
                .file_path()
                .expect("file fixture"),
            DEFAULT_TAB_PATH
        );
        assert_eq!(
            session.right.tabs[0]
                .route
                .file_path()
                .expect("file fixture"),
            DEFAULT_TAB_PATH
        );
        assert!(session.left.tabs[0].cursor_name.is_none());
        assert!(session.left.tabs[0].selected_names.is_empty());
        assert!(session.left.tabs[0].history_back.is_empty());
        assert!(session.left.tabs[0].history_forward.is_empty());
    }

    fn store_with(body: &str) -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        std::fs::write(&path, body).expect("write fixture");
        (dir, SessionStore::at(path))
    }

    /// Non-trivial fixture used by round-trip and first-flush assertions.
    /// Expected values are taken from this fixture only. The first left tab
    /// deliberately sets `sort_key`/`sort_direction`/`show_hidden` away from
    /// the table default (`Name`/`Asc`/`false`) — a fixture that left them
    /// at the default could round-trip a broken serializer/parser that
    /// silently drops these fields and no assertion would notice.
    fn non_trivial_session() -> Session {
        Session {
            active_side: PaneSide::Right,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 1,
                tabs: vec![
                    TabSession {
                        route: quickthorn_api::PaneRoute::file("/projects".to_owned()),
                        cursor_name: Some("readme.md".to_owned()),
                        selected_names: vec!["a.rs".to_owned(), "b.rs".to_owned()],
                        history_back: vec![
                            quickthorn_api::PaneRoute::file("/".to_owned()),
                            quickthorn_api::PaneRoute::file("/home".to_owned()),
                        ],
                        history_forward: vec![quickthorn_api::PaneRoute::file(
                            "/projects/src".to_owned(),
                        )],
                        sort_key: quickthorn_api::SortKey::Size,
                        sort_direction: quickthorn_api::SortDirection::Desc,
                        show_hidden: true,
                    },
                    TabSession {
                        route: quickthorn_api::PaneRoute::file("/tmp".to_owned()),
                        cursor_name: None,
                        selected_names: vec![],
                        history_back: vec![],
                        history_forward: vec![],
                        ..TabSession::default()
                    },
                ],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: quickthorn_api::PaneRoute::file("/data".to_owned()),
                    cursor_name: Some("notes.txt".to_owned()),
                    selected_names: vec!["notes.txt".to_owned()],
                    history_back: vec![quickthorn_api::PaneRoute::file("/".to_owned())],
                    history_forward: vec![],
                    ..TabSession::default()
                }],
            },
        }
    }

    /// first-class-file-preview 1.2: quick-view enablement persists as an
    /// optional field — absent (every pre-existing file) means disabled.
    #[test]
    fn quick_view_enablement_round_trips_and_absent_means_disabled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        let mut session = non_trivial_session();
        session.quick_view_enabled = true;
        store.save(&session).expect("save");
        let loaded = store.load().expect("load");
        assert!(loaded.quick_view_enabled);

        // A file that predates the field loads with quick view disabled.
        let raw = std::fs::read_to_string(dir.path().join("session.toml")).expect("read");
        let stripped: String = raw
            .lines()
            .filter(|line| !line.contains("quick_view_enabled"))
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(dir.path().join("session.toml"), stripped).expect("write");
        let older = store.load().expect("older file loads");
        assert!(!older.quick_view_enabled);
    }

    #[test]
    fn round_trip_save_and_load_preserves_non_trivial_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        let session = non_trivial_session();
        store.save(&session).expect("save");
        let loaded = store.load().expect("load");
        assert_eq!(loaded, session);
        assert_eq!(loaded.active_side, PaneSide::Right);
        assert_eq!(loaded.left.tabs.len(), session.left.tabs.len());
        assert_eq!(loaded.right.tabs.len(), session.right.tabs.len());
        assert_eq!(loaded.left.active_tab, session.left.active_tab);
        assert_eq!(
            loaded.left.tabs[0].route.file_path().expect("file fixture"),
            session.left.tabs[0]
                .route
                .file_path()
                .expect("file fixture")
        );
        assert_eq!(
            loaded.left.tabs[0].cursor_name,
            session.left.tabs[0].cursor_name
        );
        assert_eq!(
            loaded.left.tabs[0].selected_names,
            session.left.tabs[0].selected_names
        );
        assert_eq!(
            loaded.left.tabs[0].history_back,
            session.left.tabs[0].history_back
        );
        assert_eq!(
            loaded.left.tabs[0].history_forward,
            session.left.tabs[0].history_forward
        );
        assert_eq!(
            loaded.right.tabs[0]
                .route
                .file_path()
                .expect("file fixture"),
            session.right.tabs[0]
                .route
                .file_path()
                .expect("file fixture")
        );
        assert_eq!(loaded.left.tabs[0].sort_key, session.left.tabs[0].sort_key);
        assert_eq!(
            loaded.left.tabs[0].sort_direction,
            session.left.tabs[0].sort_direction
        );
        assert_eq!(
            loaded.left.tabs[0].show_hidden,
            session.left.tabs[0].show_hidden
        );
    }

    /// workspace-session / session-store spec: "An older session file still
    /// loads" — a file written before `sort_key`/`sort_direction`/
    /// `show_hidden` existed must still parse, and those tabs take the
    /// ordinary (table) defaults rather than failing to load.
    #[test]
    fn session_file_without_view_fields_loads_ordinary_defaults() {
        let (_dir, store) = store_with(
            "version = 1\nactive_side = \"left\"\n\
             [left]\nactive_tab = 0\n[[left.tabs]]\npath = \"/a\"\n\
             [right]\nactive_tab = 0\n[[right.tabs]]\npath = \"/b\"\n",
        );
        let session = store
            .load()
            .expect("a session file predating these fields must still load");
        assert_eq!(session.left.tabs[0].sort_key, quickthorn_api::SortKey::Name);
        assert_eq!(
            session.left.tabs[0].sort_direction,
            quickthorn_api::SortDirection::Asc
        );
        assert!(!session.left.tabs[0].show_hidden);
    }

    #[test]
    fn malformed_toml_fails_naming_file_and_problem() {
        let (_dir, store) = store_with("this is not [ valid toml");
        let err = store.load().expect_err("malformed TOML must fail loud");
        match err {
            SessionError::Syntax { path, reason } => {
                assert!(
                    path.ends_with("session.toml"),
                    "error must name the file, got `{path}`"
                );
                assert!(
                    !reason.is_empty(),
                    "error must carry the parse problem, got `{reason}`"
                );
            }
            other => panic!("expected SessionError::Syntax, got {other:?}"),
        }
    }

    #[test]
    fn unknown_version_fails_stating_supported_version() {
        let (_dir, store) = store_with(
            "version = 99\nactive_side = \"left\"\n[left]\nactive_tab = 0\n[[left.tabs]]\npath = \"/\"\n[right]\nactive_tab = 0\n[[right.tabs]]\npath = \"/\"\n",
        );
        let err = store.load().expect_err("unknown version must fail");
        match err {
            SessionError::UnsupportedVersion { found, supported } => {
                assert_eq!(found, 99);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            other => panic!("expected SessionError::UnsupportedVersion, got {other:?}"),
        }
        assert!(
            err.to_string().contains(&SCHEMA_VERSION.to_string()),
            "message must state the supported version, got: {err}"
        );
    }

    #[test]
    fn wrong_field_type_fails_naming_the_key() {
        let (_dir, store) = store_with("version = 1\nactive_side = 42\n");
        let err = store.load().expect_err("wrong field type must fail");
        assert!(
            matches!(err, SessionError::Syntax { .. }),
            "expected SessionError::Syntax, got {err:?}"
        );
        assert!(
            err.to_string().contains("active_side"),
            "error must name the offending key, got: {err}"
        );
    }

    #[test]
    fn unknown_active_side_fails_naming_value() {
        let (_dir, store) = store_with("version = 1\nactive_side = \"middle\"\n");
        let err = store.load().expect_err("unknown active_side must fail");
        match &err {
            SessionError::UnknownActiveSide { side } => assert_eq!(side, "middle"),
            other => panic!("expected SessionError::UnknownActiveSide, got {other:?}"),
        }
    }

    #[test]
    fn missing_fields_take_defaults() {
        let (_dir, store) = store_with("version = 1\nactive_side = \"right\"\n");
        let session = store.load().expect("missing fields are not an error");
        assert_eq!(session.active_side, PaneSide::Right);
        assert_eq!(session.left, PaneSession::default());
        assert_eq!(session.right, PaneSession::default());
    }

    #[test]
    fn first_save_creates_file_with_version_and_fields() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("session.toml");
        let store = SessionStore::at(&path);
        let session = non_trivial_session();
        store.save(&session).expect("save");

        let on_disk = std::fs::read_to_string(&path).expect("read saved file");
        assert!(
            on_disk.contains("version = 2"),
            "saved file must carry the schema version, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains("active_side = \"right\""),
            "got:\n{on_disk}"
        );
        assert!(
            on_disk.contains(
                session.left.tabs[0]
                    .route
                    .file_path()
                    .expect("file fixture")
            ),
            "left tab path from fixture must appear, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains(
                session.right.tabs[0]
                    .route
                    .file_path()
                    .expect("file fixture")
            ),
            "right tab path from fixture must appear, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains("sort_key = \"size\""),
            "non-default sort_key from fixture must appear, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains("sort_direction = \"desc\""),
            "non-default sort_direction from fixture must appear, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains("show_hidden = true"),
            "non-default show_hidden from fixture must appear, got:\n{on_disk}"
        );
    }

    #[test]
    fn save_is_atomic_no_temp_file_left_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::at(dir.path().join("session.toml"));
        store.save(&Session::default()).expect("save");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name() != "session.toml")
            .collect();
        assert!(
            leftovers.is_empty(),
            "a completed save must leave no temp files, got: {leftovers:?}"
        );
        assert_eq!(
            store.load().expect("saved file parses fully"),
            Session::default()
        );
    }

    #[test]
    fn stale_temp_file_from_interrupted_save_does_not_break_load_or_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("session.toml");
        let store = SessionStore::at(&path);
        let first = non_trivial_session();
        store.save(&first).expect("initial save");
        // Simulate a crash mid-save: a truncated temp file left behind.
        std::fs::write(dir.path().join("session.toml.tmp"), "version = [")
            .expect("write stale tmp");

        assert_eq!(
            store.load().expect("load ignores stale temp file"),
            first,
            "the last complete file survives an interrupted save"
        );
        store
            .save(&Session::default())
            .expect("save over stale tmp");
        assert_eq!(store.load().expect("load"), Session::default());
    }

    #[test]
    fn default_path_ends_with_session_toml() {
        let path = default_path().expect("data_dir resolves on CI/dev hosts");
        assert_eq!(
            path.file_name().and_then(|s| s.to_str()),
            Some("session.toml")
        );
    }

    /// Prove the unknown-version guard fires: a fixture with version 99
    /// must not silently load as defaults.
    #[test]
    fn unknown_version_guard_rejects_rather_than_defaulting() {
        let (_dir, store) = store_with("version = 99\n");
        assert!(
            matches!(
                store.load(),
                Err(SessionError::UnsupportedVersion { found: 99, .. })
            ),
            "unsupported version must not fall through to Session::default"
        );
    }
}
