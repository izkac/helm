use std::fmt;
use std::num::NonZeroU16;

use quickthorn_api::{ConnectionInfo, ConnectionKind, LocationAvailability};

const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;
const CHROME_ROWS: u16 = 4;
/// Frontend memory bound for the last-good saved-connections snapshot.
pub(crate) const MAX_RETAINED_CONNECTIONS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionForm {
    pub(crate) transport: quickthorn_api::RemoteFields,
    pub(crate) nickname: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) remote_root: Option<String>,
    pub(crate) auto_reconnect: bool,
    /// SFTP sign-in method (Space cycles it).
    pub(crate) auth: quickthorn_api::SftpAuthMethod,
    /// Private key file path, used when `auth` is `Key`.
    pub(crate) key_file: String,
}

impl Default for ConnectionForm {
    fn default() -> Self {
        Self {
            transport: Default::default(),
            nickname: String::new(),
            host: String::new(),
            port: 22,
            username: String::new(),
            remote_root: None,
            auto_reconnect: false,
            auth: quickthorn_api::SftpAuthMethod::Password,
            key_file: String::new(),
        }
    }
}

impl ConnectionForm {
    pub(crate) fn from_connection(connection: &ConnectionInfo) -> Self {
        Self {
            transport: connection.transport.clone(),
            nickname: connection.nickname.clone(),
            host: connection.host.clone(),
            port: connection.port,
            username: connection.username.clone(),
            remote_root: connection.remote_root.clone(),
            auto_reconnect: connection.auto_reconnect,
            auth: connection.auth,
            key_file: connection.key_file.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionField {
    Nickname,
    Host,
    Port,
    Username,
    RemoteRoot,
    AutoReconnect,
    Kind,
    Share,
    /// SFTP sign-in method.
    Auth,
    /// Private key file path.
    KeyFile,
}

impl ConnectionField {
    fn next(self) -> Self {
        match self {
            Self::Nickname => Self::Host,
            Self::Host => Self::Port,
            Self::Port => Self::Username,
            Self::Username => Self::RemoteRoot,
            Self::RemoteRoot => Self::AutoReconnect,
            Self::AutoReconnect => Self::Kind,
            Self::Kind => Self::Share,
            Self::Share => Self::Auth,
            Self::Auth => Self::KeyFile,
            Self::KeyFile => Self::Nickname,
        }
    }

    fn previous(self) -> Self {
        match self {
            Self::Nickname => Self::KeyFile,
            Self::KeyFile => Self::Auth,
            Self::Auth => Self::Share,
            Self::Host => Self::Nickname,
            Self::Port => Self::Host,
            Self::Username => Self::Port,
            Self::RemoteRoot => Self::Username,
            Self::AutoReconnect => Self::RemoteRoot,
            Self::Kind => Self::AutoReconnect,
            Self::Share => Self::Kind,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum NestedPrompt {
    Password { nickname: String, input: String },
    HostKeyUntrusted { host: String, port: u16 },
    HostKeyMismatch { host: String, port: u16 },
    Delete { nickname: String },
    AttemptDetails,
    KeychainConsent,
    DiscardDraft,
    Recovery,
}

impl NestedPrompt {
    pub(crate) fn password(nickname: String, input: String) -> Self {
        Self::Password { nickname, input }
    }
}

impl fmt::Debug for NestedPrompt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password { nickname, .. } => formatter
                .debug_struct("Password")
                .field("nickname", nickname)
                .field("input", &"<redacted>")
                .finish(),
            Self::HostKeyUntrusted { host, port } => formatter
                .debug_struct("HostKeyUntrusted")
                .field("host", host)
                .field("port", port)
                .finish(),
            Self::HostKeyMismatch { host, port } => formatter
                .debug_struct("HostKeyMismatch")
                .field("host", host)
                .field("port", port)
                .finish(),
            Self::Delete { nickname } => formatter
                .debug_struct("Delete")
                .field("nickname", nickname)
                .finish(),
            Self::AttemptDetails => formatter.write_str("AttemptDetails"),
            Self::KeychainConsent => formatter.write_str("KeychainConsent"),
            Self::DiscardDraft => formatter.write_str("DiscardDraft"),
            Self::Recovery => formatter.write_str("Recovery"),
        }
    }
}

pub(crate) enum PendingConnect {
    Keychain {
        nickname: String,
        host: String,
        port: u16,
        username: String,
        remote_root: String,
    },
    Password {
        nickname: String,
        host: String,
        port: u16,
        username: String,
        remote_root: String,
        password: String,
    },
}

impl Drop for PendingConnect {
    fn drop(&mut self) {
        if let Self::Password { password, .. } = self {
            password.clear();
        }
    }
}

impl PendingConnect {
    pub(crate) fn matches_endpoint(&self, host: &str, port: u16) -> bool {
        match self {
            Self::Keychain {
                host: pending_host,
                port: pending_port,
                ..
            }
            | Self::Password {
                host: pending_host,
                port: pending_port,
                ..
            } => pending_host == host && *pending_port == port,
        }
    }
}

#[derive(Default)]
pub(crate) struct ConnectionManagerState {
    connections: Vec<ConnectionInfo>,
    selected: Option<usize>,
    stale_error: Option<String>,
    action_error: Option<String>,
    /// The last terminal attempt outcome that affects the selected record,
    /// rendered as user-visible status — e.g. "Connected — password not saved"
    /// for a usable mount whose keychain write failed. The frontend-api
    /// requirement is that a frontend can distinguish a usable mount from an
    /// unsaved record; the manager otherwise shows only `Query::Connections`,
    /// which carries no save/keychain outcome.
    attempt_notice: Option<String>,
    pub(crate) form: Option<ConnectionForm>,
    pub(crate) form_record: Option<ConnectionInfo>,
    pub(crate) forget_id: Option<String>,
    pub(crate) form_kind: Option<ConnectionKind>,
    pub(crate) form_share: Option<String>,
    pub(crate) auth_record: Option<ConnectionInfo>,
    pub(crate) remember_secret: bool,
    pub(crate) save_on_connect: bool,
    pub(crate) auth_origin_id: Option<String>,
    pub(crate) attempt_id: Option<u64>,
    pub(crate) attempt: Option<quickthorn_api::ConnectionAttemptSnapshot>,
    pub(crate) recovery: Option<quickthorn_api::RecoveryTabSnapshot>,
    pub(crate) recovery_stop: Option<quickthorn_api::RecoveryStopResult>,
    pub(crate) recovery_choice: bool,
    pub(crate) inspect_focus: std::cell::Cell<Option<ConnectionField>>,
    pub(crate) open_capture: std::cell::RefCell<
        Option<(
            quickthorn_api::PaneSide,
            quickthorn_api::TabId,
            u64,
            quickthorn_api::PaneRoute,
        )>,
    >,
    pub(crate) presented_key: Option<quickthorn_api::PresentedHostKey>,
    pub(crate) inspect_scroll: std::cell::Cell<usize>,
    pub(crate) inspect_rows: std::cell::Cell<usize>,
    pub(crate) inspect_max: std::cell::Cell<usize>,
    form_focus: Option<ConnectionField>,
    form_is_new: bool,
    pub(crate) prompt: Option<NestedPrompt>,
    pending_connect: Option<PendingConnect>,
}

impl fmt::Debug for ConnectionManagerState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending_connect = self.pending_connect.as_ref().map(|pending| match pending {
            PendingConnect::Keychain { .. } => "keychain",
            PendingConnect::Password { .. } => "password-redacted",
        });
        formatter
            .debug_struct("ConnectionManagerState")
            .field("connections", &self.connections)
            .field("selected", &self.selected)
            .field("stale_error", &self.stale_error)
            .field("action_error", &self.action_error)
            .field("attempt_notice", &self.attempt_notice)
            .field("form", &self.form)
            .field("form_focus", &self.form_focus)
            .field("form_is_new", &self.form_is_new)
            .field("prompt", &self.prompt)
            .field("pending_connect", &pending_connect)
            .finish()
    }
}

impl ConnectionManagerState {
    pub(crate) fn apply_result(&mut self, connections: Vec<ConnectionInfo>) {
        let old_index = self.selected;
        let selected_id = self
            .selected_connection()
            .map(|connection| connection.id.clone());
        self.connections = connections
            .into_iter()
            .take(MAX_RETAINED_CONNECTIONS)
            .collect();
        self.selected = if self.connections.is_empty() {
            None
        } else {
            selected_id
                .as_deref()
                .and_then(|id| {
                    self.connections
                        .iter()
                        .position(|connection| connection.id == id)
                })
                .or_else(|| {
                    old_index.map(|index| index.min(self.connections.len().saturating_sub(1)))
                })
                .or(Some(0))
        };
        self.stale_error = None;
        self.action_error = None;
    }

    pub(crate) fn apply_error(&mut self, error: String) {
        self.stale_error = Some(error);
    }

    pub(crate) fn apply_action_error(&mut self, error: String) {
        self.action_error = Some(error);
    }

    /// Install the latest user-visible attempt status. Returns whether it
    /// changed, so a caller can keep its redraw decision honest.
    pub(crate) fn apply_attempt_notice(&mut self, notice: Option<String>) -> bool {
        if self.attempt_notice == notice {
            return false;
        }
        self.attempt_notice = notice;
        true
    }

    pub(crate) fn connections(&self) -> &[ConnectionInfo] {
        &self.connections
    }

    pub(crate) fn selected_nickname(&self) -> Option<&str> {
        self.selected
            .and_then(|index| self.connections.get(index))
            .map(|connection| connection.nickname.as_str())
    }

    pub(crate) fn selected_connection(&self) -> Option<&ConnectionInfo> {
        self.selected.and_then(|index| self.connections.get(index))
    }

    pub(crate) fn select_id(&mut self, id: &str) {
        self.selected = self
            .connections
            .iter()
            .position(|connection| connection.id == id);
    }

    pub(crate) fn retain_keychain_connect(&mut self, connection: &ConnectionInfo) {
        self.auth_record = Some(connection.clone());
        self.pending_connect = Some(PendingConnect::Keychain {
            nickname: connection.nickname.clone(),
            host: connection.host.clone(),
            port: connection.port,
            username: connection.username.clone(),
            remote_root: connection.remote_root.clone().unwrap_or_else(|| "/".into()),
        });
    }

    pub(crate) fn retain_password_connect(
        &mut self,
        connection: &ConnectionInfo,
        password: String,
    ) {
        self.auth_record = Some(connection.clone());
        self.pending_connect = Some(PendingConnect::Password {
            nickname: connection.nickname.clone(),
            host: connection.host.clone(),
            port: connection.port,
            username: connection.username.clone(),
            remote_root: connection.remote_root.clone().unwrap_or_else(|| "/".into()),
            password,
        });
    }

    pub(crate) fn pending_connect(&self) -> Option<&PendingConnect> {
        self.pending_connect.as_ref()
    }

    pub(crate) fn take_pending_connect(&mut self) -> Option<PendingConnect> {
        self.pending_connect.take()
    }

    pub(crate) fn clear_pending_connect(&mut self) {
        drop(self.take_pending_connect());
    }

    pub(crate) fn row_up(&mut self) {
        self.selected = self.selected.map(|index| index.saturating_sub(1));
    }

    pub(crate) fn row_down(&mut self) {
        self.selected = self.selected.map(|index| {
            index
                .saturating_add(1)
                .min(self.connections.len().saturating_sub(1))
        });
    }

    pub(crate) fn begin_new(&mut self) {
        self.action_error = None;
        self.form = Some(ConnectionForm::default());
        self.form_focus = Some(ConnectionField::Nickname);
        self.form_is_new = true;
        self.form_record = None;
        self.save_on_connect = false;
        self.form_kind = Some(ConnectionKind::Sftp);
        self.form_share = None;
    }

    pub(crate) fn begin_edit_selected(&mut self) {
        let selected = self
            .selected
            .and_then(|index| self.connections.get(index))
            .cloned();
        if let Some(connection) = selected {
            self.action_error = None;
            self.form = Some(ConnectionForm::from_connection(&connection));
            self.form_kind = Some(connection.kind);
            self.form_share = connection.share.clone();
            self.form_record = Some(connection);
            self.form_focus = Some(ConnectionField::Nickname);
            self.form_is_new = false;
            self.save_on_connect = false;
        }
    }

    pub(crate) fn cancel_form(&mut self) {
        self.form = None;
        self.form_focus = None;
        self.form_is_new = false;
        self.form_record = None;
    }

    pub(crate) fn form_is_new(&self) -> bool {
        self.form_is_new
    }

    pub(crate) fn form_dirty(&self) -> bool {
        self.form
            .as_ref()
            .is_some_and(|form| match &self.form_record {
                Some(record) => {
                    *form != ConnectionForm::from_connection(record)
                        || self.form_kind != Some(record.kind)
                        || self.form_share != record.share
                }
                None => {
                    *form != ConnectionForm::default()
                        || self.form_kind == Some(ConnectionKind::Smb)
                        || self.form_share.is_some()
                }
            })
    }

    pub(crate) fn form_focus(&self) -> Option<ConnectionField> {
        self.form_focus
    }

    pub(crate) fn focus_next(&mut self) {
        self.form_focus = self.form_focus.map(ConnectionField::next);
    }

    pub(crate) fn focus_previous(&mut self) {
        self.form_focus = self.form_focus.map(ConnectionField::previous);
    }

    pub(crate) fn type_character(&mut self, character: char) {
        let (Some(form), Some(field)) = (self.form.as_mut(), self.form_focus) else {
            return;
        };
        match field {
            ConnectionField::Nickname => form.nickname.push(character),
            ConnectionField::Host => form.host.push(character),
            ConnectionField::Port if character.is_ascii_digit() => {
                if let Some(digit) = character
                    .to_digit(10)
                    .and_then(|digit| u16::try_from(digit).ok())
                {
                    if let Some(port) = form
                        .port
                        .checked_mul(10)
                        .and_then(|port| port.checked_add(digit))
                    {
                        form.port = port;
                    }
                }
            }
            ConnectionField::Username => form.username.push(character),
            ConnectionField::RemoteRoot => form
                .remote_root
                .get_or_insert_with(String::new)
                .push(character),
            ConnectionField::AutoReconnect if character == ' ' => {
                form.auto_reconnect = !form.auto_reconnect;
            }
            ConnectionField::Kind if character == ' ' => {
                use quickthorn_api::ConnectionKind::*;
                let kind = match self.form_kind.unwrap_or(Sftp) {
                    Sftp => Smb,
                    Smb => Ftps,
                    Ftps => Ftp,
                    Ftp => WebDav,
                    WebDav => Sftp,
                };
                self.form_kind = Some(kind);
                self.form_share = None;
                form.auth = Default::default();
                form.key_file.clear();
                form.port = match kind {
                    Sftp => 22,
                    Smb => 0,
                    Ftp | Ftps => 21,
                    WebDav => 443,
                };
                form.transport = match kind {
                    Ftp => quickthorn_api::TransferProtocol::Ftp.fields(None),
                    Ftps => quickthorn_api::TransferProtocol::Ftps.fields(None),
                    WebDav => quickthorn_api::RemoteFields {
                        unencrypted: Some(false),
                        bearer: Some(false),
                        ..Default::default()
                    },
                    _ => Default::default(),
                };
            }
            ConnectionField::Share => self
                .form_share
                .get_or_insert_with(String::new)
                .push(character),
            ConnectionField::Auth if character == ' ' => {
                match self.form_kind {
                    Some(ConnectionKind::Ftps) => {
                        let implicit =
                            form.transport.tls_mode != Some(quickthorn_api::TlsMode::Implicit);
                        form.transport.tls_mode = Some(if implicit {
                            quickthorn_api::TlsMode::Implicit
                        } else {
                            quickthorn_api::TlsMode::Explicit
                        });
                        form.port = if implicit { 990 } else { 21 };
                        return;
                    }
                    Some(ConnectionKind::WebDav) => {
                        let bearer = form.transport.bearer.unwrap_or(false);
                        let plain = form.transport.unencrypted.unwrap_or(false) ^ bearer;
                        form.transport.bearer = Some(!bearer);
                        form.transport.unencrypted = Some(plain);
                        form.port = if plain { 80 } else { 443 };
                        return;
                    }
                    Some(ConnectionKind::Sftp) => {}
                    _ => return,
                }
                use quickthorn_api::SftpAuthMethod::{Agent, Key, Password};
                form.auth = match form.auth {
                    Password => Key,
                    Key => Agent,
                    Agent => Password,
                };
            }
            ConnectionField::KeyFile => form.key_file.push(character),
            ConnectionField::Kind | ConnectionField::Auth => {}
            ConnectionField::Port | ConnectionField::AutoReconnect => {}
        }
    }

    pub(crate) fn backspace(&mut self) {
        let (Some(form), Some(field)) = (self.form.as_mut(), self.form_focus) else {
            return;
        };
        match field {
            ConnectionField::Nickname => {
                form.nickname.pop();
            }
            ConnectionField::Host => {
                form.host.pop();
            }
            ConnectionField::Port => form.port /= 10,
            ConnectionField::Username => {
                form.username.pop();
            }
            ConnectionField::RemoteRoot => {
                if let Some(root) = form.remote_root.as_mut() {
                    root.pop();
                    if root.is_empty() {
                        form.remote_root = None;
                    }
                }
            }
            ConnectionField::AutoReconnect => {}
            ConnectionField::Kind | ConnectionField::Auth => {}
            ConnectionField::KeyFile => {
                form.key_file.pop();
            }
            ConnectionField::Share => {
                if let Some(share) = &mut self.form_share {
                    share.pop();
                    if share.is_empty() {
                        self.form_share = None;
                    }
                }
            }
        }
    }

    pub(crate) fn form_save_args(&self) -> Option<serde_json::Value> {
        self.form.as_ref().map(|form| {
            serde_json::json!({
                "nickname": form.nickname,
                "kind": self.form_kind.unwrap_or(ConnectionKind::Sftp),
                "share": self.form_share,
                "host": form.host,
                "port": form.port,
                "username": form.username,
                "remote_root": form.remote_root,
                "auto_reconnect": form.auto_reconnect,
            })
        })
    }

    pub(crate) fn validated_form_save_args(&self) -> Result<Option<serde_json::Value>, String> {
        let Some(form) = self.form.as_ref() else {
            return Ok(None);
        };
        let nickname = form.nickname.trim();
        if nickname.is_empty() {
            return Err("nickname is required".into());
        }
        let host = form.host.trim();
        if host.is_empty() {
            return Err("host is required".into());
        }
        let username = form.username.trim();
        let smb = self.form_kind == Some(ConnectionKind::Smb);
        if !smb && username.is_empty() {
            return Err("username is required".into());
        }
        if !smb && form.port == 0 {
            return Err("port must be between 1 and 65535".into());
        }
        if smb
            && self
                .form_share
                .as_deref()
                .is_none_or(|share| share.trim().is_empty())
        {
            return Err("share is required".into());
        }
        let key = !smb && form.auth == quickthorn_api::SftpAuthMethod::Key;
        if key && form.key_file.trim().is_empty() {
            return Err("key file is required for key sign-in".into());
        }
        let mut args = serde_json::json!({
            "nickname": nickname,
            "kind": self.form_kind.unwrap_or(ConnectionKind::Sftp),
            "share": self.form_share,
            "host": host,
            "port": form.port,
            "username": username,
            "remote_root": form.remote_root,
            "auto_reconnect": form.auto_reconnect,
        });
        if let Some(fields) = args.as_object_mut() {
            let mut options = form.transport.clone();
            options.base_path = None;
            if let Ok(serde_json::Value::Object(extra)) = serde_json::to_value(options) {
                fields.extend(extra)
            }
        }
        // A password record carries no `auth` on the wire, so the method is
        // only named when it is, or replaces, something else.
        let stored_other = self
            .form_record
            .as_ref()
            .is_some_and(|record| !record.auth.is_password());
        if !smb && (!form.auth.is_password() || stored_other) {
            args["auth"] = serde_json::json!(form.auth);
        }
        if key {
            args["key_file"] = serde_json::json!(form.key_file.trim());
        }
        Ok(Some(args))
    }

    pub(crate) fn form_command(
        &self,
        mut args: serde_json::Value,
    ) -> (&'static str, serde_json::Value) {
        let Some(original) = &self.form_record else {
            return ("connections.create", args);
        };
        let old = serde_json::to_value(original).unwrap_or_default();
        if let Some(fields) = args.as_object_mut() {
            fields.retain(|key, value| old.get(key) != Some(value));
            fields.insert("id".into(), serde_json::Value::String(original.id.clone()));
            if fields.len() == 2 && fields.contains_key("nickname") {
                let name = fields.remove("nickname").unwrap_or_default();
                fields.insert("name".into(), name);
                return ("connections.rename", args);
            }
        }
        ("connections.update", args)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionLayout {
    Ready { visible_rows: NonZeroU16 },
    Minimum,
}

impl ConnectionLayout {
    pub(crate) fn for_size(width: u16, height: u16) -> Self {
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return Self::Minimum;
        }
        match NonZeroU16::new(height.saturating_sub(CHROME_ROWS)) {
            Some(visible_rows) => Self::Ready { visible_rows },
            None => Self::Minimum,
        }
    }

    pub(crate) fn visible_rows(self) -> Option<NonZeroU16> {
        match self {
            Self::Ready { visible_rows } => Some(visible_rows),
            Self::Minimum => None,
        }
    }

    pub(crate) fn for_visible_rows(rows: u16) -> Self {
        NonZeroU16::new(rows).map_or(Self::Minimum, |visible_rows| Self::Ready { visible_rows })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionRow {
    pub(crate) nickname: String,
    pub(crate) kind: String,
    pub(crate) endpoint: String,
    pub(crate) root: String,
    pub(crate) auto_reconnect: bool,
    pub(crate) connected: bool,
    pub(crate) availability: String,
    pub(crate) credential_present: bool,
    pub(crate) show_credential_badge: bool,
    pub(crate) selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConnectionProjection {
    pub(crate) rows: Vec<ConnectionRow>,
    pub(crate) stale: bool,
    pub(crate) error: Option<String>,
    /// User-visible status for the selected record's connection attempt, when
    /// it differs from "connected and saved" — e.g. a usable mount whose
    /// keychain write failed. `None` when there is nothing to say.
    pub(crate) notice: Option<String>,
    pub(crate) minimum_size: bool,
}

fn visible_error(state: &ConnectionManagerState) -> Option<String> {
    match (&state.stale_error, &state.action_error) {
        (Some(query), Some(action)) => {
            Some(format!("{query}\nPrevious action also failed: {action}"))
        }
        (Some(query), None) => Some(query.clone()),
        (None, Some(action)) => Some(action.clone()),
        (None, None) => None,
    }
}

pub(crate) fn project_connections(
    state: &ConnectionManagerState,
    layout: ConnectionLayout,
) -> ConnectionProjection {
    let Some(visible_rows) = layout.visible_rows() else {
        return ConnectionProjection {
            rows: Vec::new(),
            stale: state.stale_error.is_some(),
            error: visible_error(state),
            notice: state.attempt_notice.clone(),
            minimum_size: true,
        };
    };
    let count = usize::from(visible_rows.get());
    let selected = state.selected.unwrap_or(0);
    let start = selected / count * count;
    let rows = state
        .connections
        .iter()
        .enumerate()
        .skip(start)
        .take(count)
        .map(|(index, connection)| ConnectionRow {
            nickname: connection.nickname.clone(),
            kind: match connection.kind {
                ConnectionKind::Sftp => "SFTP".into(),
                other if connection.transport.unencrypted == Some(true) => {
                    format!("{} unencrypted", other.as_str())
                }
                other @ (ConnectionKind::Ftp | ConnectionKind::Ftps | ConnectionKind::WebDav) => {
                    other.as_str().to_uppercase()
                }
                ConnectionKind::Smb => "SMB".into(),
            },
            endpoint: match connection.kind {
                ConnectionKind::Sftp
                | ConnectionKind::Ftp
                | ConnectionKind::Ftps
                | ConnectionKind::WebDav => format!(
                    "{}@{}:{}",
                    connection.username, connection.host, connection.port
                ),
                ConnectionKind::Smb => connection.host.clone(),
            },
            root: match connection.kind {
                ConnectionKind::Sftp
                | ConnectionKind::Ftp
                | ConnectionKind::Ftps
                | ConnectionKind::WebDav => {
                    connection.remote_root.clone().unwrap_or_else(|| "/".into())
                }
                ConnectionKind::Smb => connection.share.clone().unwrap_or_default(),
            },
            auto_reconnect: connection.auto_reconnect,
            connected: connection.connected,
            availability: match connection.availability {
                LocationAvailability::Available => "available",
                LocationAvailability::Unavailable => "unavailable",
                LocationAvailability::Unknown => "unknown",
            }
            .into(),
            credential_present: connection.credential_present,
            show_credential_badge: connection.kind != ConnectionKind::Smb,
            selected: state.selected == Some(index),
        })
        .collect();
    ConnectionProjection {
        rows,
        stale: state.stale_error.is_some(),
        error: visible_error(state),
        notice: state.attempt_notice.clone(),
        minimum_size: false,
    }
}

pub(crate) fn format_connection_row(row: &ConnectionRow) -> String {
    let marker = if row.selected { ">" } else { " " };
    let connected = if row.connected {
        "connected"
    } else {
        "disconnected"
    };
    let credential = if row.show_credential_badge {
        if row.credential_present {
            " [credential]"
        } else {
            " [no credential]"
        }
    } else {
        ""
    };
    let auto = if row.auto_reconnect { " [auto]" } else { "" };
    format!(
        "{marker} {} [{}] {} {} [{connected}]{credential}{auto} {}",
        row.nickname, row.kind, row.endpoint, row.root, row.availability
    )
}

pub(crate) fn connect_needs_password(connection: &ConnectionInfo) -> bool {
    // Only a password is asked for up front. A key asks for its passphrase
    // only when core reports one is needed; the agent never asks.
    connection.kind != ConnectionKind::Smb
        && connection.auth.is_password()
        && !connection.credential_present
}

#[cfg(test)]
mod tests {
    use quickthorn_api::{ConnectionInfo, ConnectionKind, LocationAvailability};

    use super::{
        connect_needs_password, format_connection_row, project_connections, ConnectionForm,
        ConnectionLayout, ConnectionManagerState, NestedPrompt, PendingConnect,
        MAX_RETAINED_CONNECTIONS,
    };

    #[test]
    fn additional_remote_protocols_form_cycles_transport_and_defaults() {
        let mut manager = ConnectionManagerState::default();
        manager.begin_new();
        for (field, text) in [
            (super::ConnectionField::Nickname, "lab"),
            (super::ConnectionField::Host, "lab.example"),
            (super::ConnectionField::Username, "alice"),
        ] {
            while manager.form_focus() != Some(field) {
                manager.focus_next();
            }
            text.chars().for_each(|c| manager.type_character(c));
        }
        while manager.form_focus() != Some(super::ConnectionField::Kind) {
            manager.focus_next();
        }
        manager.type_character(' '); // SMB
        for (kind, port, plain) in [
            ("ftps", 21, false),
            ("ftp", 21, true),
            ("webdav", 443, false),
        ] {
            manager.type_character(' ');
            let args = manager.validated_form_save_args().unwrap().unwrap();
            assert_eq!(args["kind"], kind);
            assert_eq!(args["port"], port);
            assert_eq!(args["unencrypted"].as_bool().unwrap_or(false), plain);
        }
    }

    /// `sftp-key-agent-sign-in`: the form offers the sign-in method, a key
    /// needs its file, and only a password is asked for up front.
    #[test]
    fn form_offers_the_sftp_sign_in_method() {
        use quickthorn_api::SftpAuthMethod;
        let mut manager = ConnectionManagerState::default();
        manager.begin_new();
        for (field, text) in [
            (super::ConnectionField::Nickname, "lab"),
            (super::ConnectionField::Host, "lab.example"),
            (super::ConnectionField::Username, "alice"),
        ] {
            while manager.form_focus() != Some(field) {
                manager.focus_next();
            }
            text.chars().for_each(|c| manager.type_character(c));
        }
        let saved = |manager: &ConnectionManagerState| manager.validated_form_save_args();
        let password = saved(&manager).expect("valid").expect("form");
        assert!(password.get("auth").is_none(), "password is the default");

        while manager.form_focus() != Some(super::ConnectionField::Auth) {
            manager.focus_next();
        }
        manager.type_character(' ');
        assert!(
            saved(&manager).is_err_and(|message| message.contains("key file")),
            "key sign-in needs its file"
        );
        manager.focus_next();
        "/keys/id".chars().for_each(|c| manager.type_character(c));
        let key = saved(&manager).expect("valid").expect("form");
        assert_eq!(key["auth"], "key");
        assert_eq!(key["key_file"], "/keys/id");

        manager.focus_previous();
        manager.type_character(' ');
        let agent = saved(&manager).expect("valid").expect("form");
        assert_eq!(agent["auth"], "agent");
        assert!(agent.get("key_file").is_none());

        let mut record = connection("lab", "lab.example", false);
        record.credential_present = false;
        assert!(connect_needs_password(&record));
        for auth in [SftpAuthMethod::Key, SftpAuthMethod::Agent] {
            record.auth = auth;
            assert!(!connect_needs_password(&record));
        }
    }

    fn connection(nickname: &str, host: &str, connected: bool) -> ConnectionInfo {
        ConnectionInfo {
            transport: Default::default(),
            id: format!("c-record-{nickname}"),
            nickname: nickname.into(),
            kind: ConnectionKind::Sftp,
            host: host.into(),
            port: if connected { 2222 } else { 22 },
            username: format!("{nickname}-user"),
            remote_root: connected.then(|| "/srv/connected".into()),
            auto_reconnect: connected,
            share: None,
            location_id: format!("sftp:{nickname}"),
            connected,
            availability: if connected {
                LocationAvailability::Available
            } else {
                LocationAvailability::Unknown
            },
            credential_present: !connected,
            auth: Default::default(),
            key_file: None,
        }
    }

    fn smb_connection(nickname: &str, host: &str, share: &str, connected: bool) -> ConnectionInfo {
        ConnectionInfo {
            transport: Default::default(),
            id: format!("c-record-{nickname}"),
            nickname: nickname.into(),
            kind: ConnectionKind::Smb,
            host: host.into(),
            port: 0,
            username: "should-not-appear".into(),
            remote_root: Some("/should-not-appear".into()),
            auto_reconnect: false,
            share: Some(share.into()),
            location_id: format!("loc:/mnt/{host}/{share}"),
            connected,
            availability: if connected {
                LocationAvailability::Available
            } else {
                LocationAvailability::Unknown
            },
            credential_present: false,
            auth: Default::default(),
            key_file: None,
        }
    }

    fn fixture() -> Vec<ConnectionInfo> {
        vec![
            connection("alpha-discriminating", "alpha.example", false),
            connection("bravo-selected", "bravo.example", true),
            connection("charlie-discriminating", "charlie.example", false),
        ]
    }

    #[test]
    fn task_1_4_projects_non_secret_connection_rows_and_status() {
        let mut state = ConnectionManagerState::default();
        state.apply_result(fixture());
        state.row_down();

        let projection = project_connections(&state, ConnectionLayout::for_size(100, 16));
        let row = projection
            .rows
            .iter()
            .find(|row| row.nickname == "bravo-selected")
            .expect("selected fixture row");
        assert_eq!(row.kind, "SFTP");
        assert_eq!(row.endpoint, "bravo-selected-user@bravo.example:2222");
        assert_eq!(row.root, "/srv/connected");
        assert!(row.auto_reconnect);
        assert!(row.connected);
        assert!(!row.credential_present);
        assert!(row.selected);
    }

    #[test]
    fn smb_row_shows_share_without_sftp_endpoint_or_credential_badge() {
        let host = "atheneum";
        let share = "multimedia";
        let sftp = connection("alpha-discriminating", "alpha.example", false);
        let smb = smb_connection("media", host, share, true);
        let mut state = ConnectionManagerState::default();
        state.apply_result(vec![sftp.clone(), smb.clone()]);
        state.row_down();

        let projection = project_connections(&state, ConnectionLayout::for_size(100, 16));
        let row = projection
            .rows
            .iter()
            .find(|row| row.nickname == smb.nickname)
            .expect("SMB fixture row");
        assert_eq!(row.kind, "SMB");
        assert_eq!(row.endpoint, host);
        assert_eq!(row.root, share);
        assert!(!row.endpoint.contains('@'));
        assert!(
            !row.endpoint.contains(&format!(":{}", smb.port)),
            "SMB endpoint must not use the SFTP host:port form, got {}",
            row.endpoint
        );
        assert_ne!(
            row.endpoint,
            format!("{}@{}:{}", sftp.username, sftp.host, sftp.port)
        );
        assert!(!row.credential_present);
        assert!(!row.show_credential_badge);
        let line = format_connection_row(row);
        assert!(
            line.contains(share),
            "list line must show share, got {line}"
        );
        assert!(
            !line.to_ascii_lowercase().contains("credential"),
            "SMB list line must not show a Quickthorn credential badge, got {line}"
        );

        let sftp_row = projection
            .rows
            .iter()
            .find(|row| row.nickname == sftp.nickname)
            .expect("SFTP fixture row");
        assert!(sftp_row.show_credential_badge);
        let sftp_line = format_connection_row(sftp_row);
        assert!(
            sftp_line.to_ascii_lowercase().contains("credential"),
            "SFTP list line still shows credential state, got {sftp_line}"
        );
        assert!(row.selected);
        assert!(row.connected);
        assert!(!connect_needs_password(&smb));
        let mut sftp_first_time = sftp.clone();
        sftp_first_time.credential_present = false;
        assert!(connect_needs_password(&sftp_first_time));
        assert!(!connect_needs_password(&sftp));
    }

    #[test]
    fn task_1_4_selection_reconciles_by_discriminating_nickname() {
        let rows = fixture();
        let mut state = ConnectionManagerState::default();
        state.apply_result(rows.clone());
        state.row_down();
        assert_eq!(state.selected_nickname(), Some("bravo-selected"));

        state.apply_result(vec![rows[2].clone(), rows[1].clone(), rows[0].clone()]);
        assert_eq!(state.selected_nickname(), Some("bravo-selected"));
        state.row_down();
        assert_eq!(state.selected_nickname(), Some("alpha-discriminating"));
        let replacement = connection("delta-clamped", "delta.example", false);
        state.apply_result(vec![rows[2].clone(), replacement]);
        assert_eq!(state.selected_nickname(), Some("delta-clamped"));
    }

    #[test]
    fn task_1_4_create_and_edit_forms_are_secret_free() {
        let create = ConnectionForm::default();
        assert!(create.nickname.is_empty());
        assert_eq!(create.port, 22);

        let saved = &fixture()[1];
        let edit = ConnectionForm::from_connection(saved);
        assert_eq!(edit.nickname, saved.nickname);
        assert_eq!(edit.host, saved.host);
        assert_eq!(edit.username, saved.username);
        assert_eq!(edit.remote_root, saved.remote_root);
        assert_eq!(edit.auto_reconnect, saved.auto_reconnect);
        // No secret field; `auth: Password` is the sign-in method's name.
        assert!(!format!("{edit:?}")
            .to_ascii_lowercase()
            .replace("auth: password", "")
            .contains("pass"));
    }

    #[test]
    fn task_1_4_nested_prompts_are_explicit_and_password_debug_is_redacted() {
        let password = NestedPrompt::password("bravo-selected".into(), "fixture-secret".into());
        let host_key = NestedPrompt::HostKeyUntrusted {
            host: "bravo.example".into(),
            port: 22,
        };
        let delete = NestedPrompt::Delete {
            nickname: "bravo-selected".into(),
        };

        assert!(matches!(password, NestedPrompt::Password { .. }));
        assert!(matches!(host_key, NestedPrompt::HostKeyUntrusted { .. }));
        assert!(matches!(delete, NestedPrompt::Delete { .. }));
        let rendered = format!("{password:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("fixture-secret"));
    }

    #[test]
    fn task_4_2_pending_retry_is_typed_private_and_secret_free_in_debug_and_projection() {
        let secret = "task-4-2-unique-secret";
        let rows = fixture();
        let mut state = ConnectionManagerState::default();
        state.apply_result(rows.clone());

        state.retain_password_connect(&rows[0], secret.to_string());
        let Some(PendingConnect::Password {
            nickname,
            host,
            port,
            username,
            remote_root,
            password,
        }) = state.pending_connect()
        else {
            panic!("password retry must be retained while TOFU is open");
        };
        assert_eq!(nickname, &rows[0].nickname);
        assert_eq!(host, &rows[0].host);
        assert_eq!(*port, rows[0].port);
        assert_eq!(username, &rows[0].username);
        assert_eq!(remote_root, "/");
        assert_eq!(password, secret);
        assert!(!format!("{state:?}").contains(secret));
        let projection = project_connections(&state, ConnectionLayout::for_size(100, 16));
        assert!(!format!("{projection:?}").contains(secret));

        state.retain_keychain_connect(&rows[1]);
        assert!(matches!(
            state.pending_connect(),
            Some(PendingConnect::Keychain { nickname, .. }) if nickname == "bravo-selected"
        ));
        assert!(!format!("{state:?}").contains(secret));

        state.clear_pending_connect();
        assert!(state.pending_connect().is_none());
    }

    #[test]
    fn task_1_4_stale_and_responsive_minimum_projection_preserve_last_good() {
        let mut state = ConnectionManagerState::default();
        let oversized = (0..MAX_RETAINED_CONNECTIONS.saturating_add(3))
            .map(|index| {
                connection(
                    &format!("bounded-{index}"),
                    &format!("host-{index}.example"),
                    false,
                )
            })
            .collect::<Vec<_>>();
        state.apply_result(oversized);
        assert_eq!(state.connections().len(), MAX_RETAINED_CONNECTIONS);
        let before = state.connections().to_vec();
        state.apply_error("connections TOML malformed".into());

        let narrow = ConnectionLayout::for_size(50, 8);
        let wide = ConnectionLayout::for_size(100, 16);
        assert!(
            wide.visible_rows().expect("wide rows") > narrow.visible_rows().expect("narrow rows")
        );
        let stale = project_connections(&state, narrow);
        assert!(stale.stale);
        assert_eq!(state.connections(), before.as_slice());
        assert!(!stale.rows.is_empty());

        let minimum = ConnectionLayout::for_size(20, 3);
        assert!(minimum.visible_rows().is_none());
        let projection = project_connections(&state, minimum);
        assert!(projection.minimum_size);
        assert!(projection.rows.is_empty());
    }
}
