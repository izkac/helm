//! Version 2 schema beside the legacy loader; encode_v2 never touches disk.
use super::*;
use quickthorn_api::{PaneRoute, RemoteRouteIdentity};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    #[serde(default = "left_side")]
    active_side: String,
    #[serde(default, skip_serializing_if = "is_false")]
    quick_view_enabled: bool,
    #[serde(default)]
    left: Pane,
    #[serde(default)]
    right: Pane,
}
fn is_false(value: &bool) -> bool {
    !value
}
fn left_side() -> String {
    "left".into()
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pane {
    #[serde(default)]
    active_tab: usize,
    #[serde(default)]
    tabs: Vec<SavedTab>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedTab {
    route: PaneRoute,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_name: Option<String>,
    #[serde(default)]
    selected_names: Vec<String>,
    #[serde(default)]
    history_back: Vec<PaneRoute>,
    #[serde(default)]
    history_forward: Vec<PaneRoute>,
    #[serde(default)]
    sort_key: Option<String>,
    #[serde(default)]
    sort_direction: Option<String>,
    #[serde(default)]
    show_hidden: bool,
}
fn syntax(path: &Path, reason: impl Into<String>) -> SessionError {
    SessionError::Syntax {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}
fn validate_route(path: &Path, route: &PaneRoute) -> Result<(), SessionError> {
    let host_valid = |host: &str| {
        quickthorn_platform::drives::SmbIdentity::new(host, "validation")
            .is_some_and(|identity| identity.host == host)
    };
    let relative_valid = |value: &str| {
        !value.starts_with('/')
            && !value.contains('\\')
            && !value.chars().any(char::is_control)
            && value.split('/').all(|part| part != ".." && part != ".")
    };
    let remote_valid = |remote: &Option<RemoteRouteIdentity>| match remote {
        None => true,
        Some(RemoteRouteIdentity::Smb {
            host,
            share,
            relative_path,
        }) => {
            host_valid(host)
                && quickthorn_platform::drives::SmbIdentity::new(host, share).is_some()
                && relative_valid(relative_path)
        }
        Some(RemoteRouteIdentity::Transfer {
            host,
            port,
            username,
            root,
            relative_path,
            ..
        })
        | Some(RemoteRouteIdentity::Sftp {
            host,
            port,
            username,
            root,
            relative_path,
        }) => {
            host_valid(host)
                && *port != 0
                && !username.chars().any(char::is_control)
                && root.starts_with('/')
                && quickthorn_vfs::VPath::parse(root).is_ok()
                && relative_valid(relative_path)
        }
    };
    let valid = match route {
        PaneRoute::File { path: file, remote } => {
            quickthorn_vfs::VPath::parse(file.as_str()).is_ok() && remote_valid(remote)
        }
        PaneRoute::Network { .. } => true,
        PaneRoute::Server { host, .. } => host_valid(host),
        // Task 2.1 lands the shape; task 2.2 exercises the "known remote,
        // unresolved endpoint" (`remote: None`) and legacy-migration cases
        // this same validation already covers via `remote_valid`.
        PaneRoute::Unavailable {
            path: file, remote, ..
        } => quickthorn_vfs::VPath::parse(file.as_str()).is_ok() && remote_valid(remote),
        // Trash routes are session-scoped and MUST NOT be persisted to session.toml.
        PaneRoute::Trash { .. } => false,
        PaneRoute::GitRevision {
            path: file,
            repo_root,
            commit_oid,
            short_oid,
            requested_ref,
            relative_path,
        } => {
            quickthorn_vfs::VPath::parse(file.as_str()).is_ok()
                && !repo_root.is_empty()
                && !repo_root.chars().any(char::is_control)
                && (commit_oid.len() == 40 || commit_oid.len() == 64)
                && commit_oid.bytes().all(|b| b.is_ascii_hexdigit())
                && !short_oid.is_empty()
                && !short_oid.chars().any(char::is_control)
                && !requested_ref.is_empty()
                && !requested_ref.chars().any(char::is_control)
                && relative_valid(relative_path)
        }
    };
    if valid {
        Ok(())
    } else {
        Err(syntax(
            path,
            "invalid route path or canonical remote identity",
        ))
    }
}
pub(super) fn bounded(routes: Vec<PaneRoute>) -> Vec<PaneRoute> {
    let skip = routes.len().saturating_sub(100);
    routes.into_iter().skip(skip).collect()
}
fn pane_in(path: &Path, pane: Pane) -> Result<PaneSession, SessionError> {
    let mut tabs = Vec::new();
    for tab in pane.tabs {
        for route in std::iter::once(&tab.route)
            .chain(&tab.history_back)
            .chain(&tab.history_forward)
        {
            validate_route(path, route)?;
        }
        tabs.push(TabSession {
            route: tab.route,
            cursor_name: tab.cursor_name.filter(|n| !n.is_empty()),
            selected_names: tab.selected_names,
            history_back: bounded(tab.history_back),
            history_forward: bounded(tab.history_forward),
            sort_key: tab
                .sort_key
                .as_deref()
                .and_then(parse_tab_sort_key)
                .unwrap_or(quickthorn_api::SortKey::Name),
            sort_direction: tab
                .sort_direction
                .as_deref()
                .and_then(parse_tab_sort_direction)
                .unwrap_or(quickthorn_api::SortDirection::Asc),
            show_hidden: tab.show_hidden,
        });
    }
    if tabs.is_empty() {
        tabs.push(TabSession::default());
    }
    Ok(PaneSession {
        active_tab: if pane.active_tab < tabs.len() {
            pane.active_tab
        } else {
            0
        },
        tabs,
    })
}
pub(super) fn decode(path: &Path, source: &str) -> Result<Session, SessionError> {
    let doc: Document = toml::from_str(source).map_err(|e| syntax(path, e.to_string()))?;
    Ok(Session {
        active_side: parse_active_side(&doc.active_side)?,
        quick_view_enabled: doc.quick_view_enabled,
        left: pane_in(path, doc.left)?,
        right: pane_in(path, doc.right)?,
    })
}
fn pane_out_v2(pane: &PaneSession) -> Pane {
    Pane {
        active_tab: pane.active_tab,
        tabs: pane
            .tabs
            .iter()
            .map(|tab| SavedTab {
                route: tab.route.clone(),
                cursor_name: tab.cursor_name.clone(),
                selected_names: tab.selected_names.clone(),
                history_back: bounded(tab.history_back.clone()),
                history_forward: bounded(tab.history_forward.clone()),
                sort_key: Some(tab_sort_key_as_str(tab.sort_key).into()),
                sort_direction: Some(tab_sort_direction_as_str(tab.sort_direction).into()),
                show_hidden: tab.show_hidden,
            })
            .collect(),
    }
}
impl SessionStore {
    /// Validate and encode typed routes without writing or converting the store.
    pub fn encode_v2(&self, session: &Session) -> Result<String, SessionError> {
        for tab in session.left.tabs.iter().chain(&session.right.tabs) {
            for route in std::iter::once(&tab.route)
                .chain(&tab.history_back)
                .chain(&tab.history_forward)
            {
                validate_route(&self.path, route)?;
            }
        }
        toml::to_string_pretty(&Document {
            version: 2,
            active_side: active_side_str(session.active_side).into(),
            quick_view_enabled: session.quick_view_enabled,
            left: pane_out_v2(&session.left),
            right: pane_out_v2(&session.right),
        })
        .map_err(|e| syntax(&self.path, e.to_string()))
    }
}
