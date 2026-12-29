//! Shared real-filesystem fixture for the durable-identity CLI product loops.
#![allow(dead_code, clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{FolderOpenResult, FolderWorkStatus, HotlistWindow, Query, QueryResult};
use quickthorn_core::favorite_state_store::{
    FavoriteStateDay, FavoriteStateDocument, FavoriteStateStore,
};
use quickthorn_core::{FavoriteStore, LocalCalendar, SettingsStore, SystemLocalCalendar};
use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityCancelToken, IdentityCapture, OsFolderIdentity,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Fixture {
    _temp: tempfile::TempDir,
    pub root: PathBuf,
    origin: PathBuf,
    pub stores: PathBuf,
    pub favorites: FavoriteStore,
    pub state: FavoriteStateStore,
    pub settings: SettingsStore,
}

impl Fixture {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let owned = fs::canonicalize(temp.path()).unwrap();
        let root = owned.join("root");
        let origin = owned.join("origin");
        let stores = owned.join("stores");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&origin).unwrap();
        fs::write(origin.join("origin.txt"), b"unchanged pane listing").unwrap();
        fs::create_dir(&stores).unwrap();
        let favorites = FavoriteStore::at(stores.join("favorites.toml"));
        let state = FavoriteStateStore::for_favorites(&favorites);
        let settings = SettingsStore::at(stores.join("settings.toml"));
        Self {
            _temp: temp,
            root,
            origin,
            stores,
            favorites,
            state,
            settings,
        }
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        assert_eq!(path.parent(), Some(self.root.as_path()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("arrival.txt"), b"durable identity payload").unwrap();
        fs::write(path.join("small.txt"), b"x").unwrap();
        fs::write(path.join("ignored.bin"), b"filtered out").unwrap();
        path
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env("QUICKTHORN_HOTLIST_FILE", self.favorites.path());
        command
    }

    pub fn start(&self, name: &str) -> Live {
        let mut command = self.command();
        command.args(["workspace", "--root"]).arg(&self.origin);
        for (flag, file) in [
            ("--session-store", "session.toml"),
            ("--connections-store", "connections.toml"),
            ("--settings-store", "settings.toml"),
            ("--suggestions-store", "suggestions.toml"),
            ("--saved-searches-store", "searches.json"),
        ] {
            command.arg(flag).arg(self.stores.join(file));
        }
        command.arg("--hotlist-store").arg(self.favorites.path());
        command.args(["--no-auto-reconnect", "--fake-credentials"]);
        Live::start(command, name, self.root.parent().unwrap())
    }

    pub fn metadata(&self) -> Vec<u8> {
        fs::read(self.favorites.path()).unwrap()
    }

    pub fn state_when(
        &self,
        predicate: impl Fn(&FavoriteStateDocument) -> bool,
    ) -> FavoriteStateDocument {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state = self.state.load().unwrap();
            if predicate(&state) {
                return state;
            }
            assert!(
                Instant::now() < deadline,
                "sidecar did not reach expected domain state"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn recorded_identity(&self, id: &str, path: &Path) -> FavoriteStateDocument {
        let expected = captured(path);
        self.state_when(|doc| {
            doc.favorite
                .iter()
                .any(|record| record.id == id && record.identity.as_ref() == Some(&expected))
        })
    }

    pub fn disable_health(&self) {
        let output = self
            .command()
            .args(["settings", "--store"])
            .arg(self.settings.path())
            .args(["set", "favorites.record_health", "false"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!self.settings.load().unwrap().favorites.record_health);
        let text: toml::Value = fs::read_to_string(self.settings.path())
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(text["favorites"]["record_health"].as_bool(), Some(false));
    }
}

pub fn local(path: &Path) -> quickthorn_api::FavoriteTarget {
    quickthorn_core::favorite_local_target(&quickthorn_vfs::VPath::from_os_path(path).unwrap())
}
pub fn vpath(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(path).unwrap().display()
}
pub fn captured(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("real fixture requires supported native identity: {other:?}"),
    }
}
pub fn today() -> FavoriteStateDay {
    FavoriteStateDay::from_local_date(SystemLocalCalendar::default().snapshot().unwrap())
}
pub fn assert_today(day: &FavoriteStateDay, before: &FavoriteStateDay) {
    let after = today();
    assert!(
        day == before || day == &after,
        "recorded {day}; actual local calendar {before}..{after}"
    );
}

pub struct Live {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    reader: Option<JoinHandle<()>>,
    errors: Option<JoinHandle<String>>,
    transcript: Vec<String>,
    name: String,
    owned: PathBuf,
}
impl Live {
    fn start(mut command: Command, name: &str, owned: &Path) -> Self {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text).unwrap();
            text
        });
        let (tx, lines) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            lines,
            reader: Some(reader),
            errors: Some(errors),
            transcript: vec![],
            name: name.into(),
            owned: owned.into(),
        }
    }
    pub fn send(&mut self, text: &str) {
        self.transcript.push(format!("> {text}"));
        writeln!(self.input.as_mut().unwrap(), "{text}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }
    pub fn row(&mut self, prefix: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|error| {
                    let until = Instant::now() + Duration::from_secs(1);
                    while self.child.try_wait().unwrap().is_none() && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    if self.child.try_wait().unwrap().is_none() {
                        self.child.kill().unwrap();
                    }
                    self.child.wait().unwrap();
                    let errors = self.errors.take().unwrap().join().unwrap();
                    panic!(
                        "waiting for {prefix}: {error}; stderr: {errors}; transcript: {:?}",
                        self.transcript
                    )
                });
            self.transcript.push(line.clone());
            if let Some(json) = line.strip_prefix(&format!("{prefix}: ")) {
                return serde_json::from_str(json).unwrap();
            }
        }
    }
    pub fn record(&mut self, directive: &str, prefix: &str) -> Value {
        self.send(directive);
        self.row(prefix)
    }
    pub fn api(&mut self, query: Query) -> QueryResult {
        let value = self.record(&format!("query-api {}", json!(query)), "result");
        serde_json::from_value(value).unwrap()
    }
    pub fn workspace(&mut self) -> quickthorn_api::WorkspaceSnapshot {
        match self.api(Query::Workspace) {
            QueryResult::Workspace(value) => value,
            other => panic!("workspace: {other:?}"),
        }
    }
    pub fn hotlist(&mut self) -> HotlistWindow {
        serde_json::from_value(self.record("query hotlist", "hotlist")).unwrap()
    }
    pub fn add(
        &mut self,
        record: quickthorn_api::FavoriteRecord,
    ) -> quickthorn_api::FavoriteMutationResult {
        let revision = self.hotlist().revision;
        serde_json::from_value(self.record(
            &format!(
                "exec hotlist.add {}",
                json!({"record":record,"expected_revision":revision})
            ),
            "favorite-mutation",
        ))
        .unwrap()
    }
    pub fn open(&mut self, args: Value) -> FolderOpenResult {
        let result =
            serde_json::from_value(self.record(&format!("exec hotlist.go {args}"), "folder-open"))
                .unwrap();
        self.settle(result)
    }
    pub fn refused_open(&mut self, args: Value) -> FolderOpenResult {
        let refused = self.record(&format!("exec-refused hotlist.go {args}"), "refused");
        assert_eq!(refused["id"], "hotlist.go");
        assert!(refused["error"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
        match self.api(Query::FolderOpen {
            intent: args["intent"].as_str().unwrap().into(),
        }) {
            QueryResult::FolderOpen(result) => result,
            other => panic!("retained ordinary failure: {other:?}"),
        }
    }
    pub fn settle(&mut self, mut result: FolderOpenResult) -> FolderOpenResult {
        let deadline = Instant::now() + Duration::from_secs(15);
        while result.status == FolderWorkStatus::Pending {
            assert!(
                Instant::now() < deadline,
                "open remained pending: {result:?}"
            );
            result = match self.api(Query::FolderOpen {
                intent: result.intent.clone(),
            }) {
                QueryResult::FolderOpen(current) => current,
                other => panic!("open: {other:?}"),
            };
            std::thread::sleep(Duration::from_millis(10));
        }
        result
    }
    pub fn listing(&mut self, tab: quickthorn_api::TabId) -> quickthorn_api::WindowResult {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let window = match self.api(Query::ListWindow {
                tab,
                offset: 0,
                len: 50,
            }) {
                QueryResult::Window(window) => window,
                other => panic!("window: {other:?}"),
            };
            if window.complete {
                assert!(window.listing_error.is_none());
                return window;
            }
            assert!(Instant::now() < deadline, "listing did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    pub fn stop(mut self) {
        self.send("quit");
        self.input.take();
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "owned CLI did not quit");
            std::thread::sleep(Duration::from_millis(10));
        };
        self.reader.take().unwrap().join().unwrap();
        let errors = self.errors.take().unwrap().join().unwrap();
        assert!(status.success(), "CLI exit {status}: {errors}");
        // These sessions reopen saved tabs on purpose, which is not `--root`.
        let expected = |line: &str| line.starts_with("session restore: the saved session was");
        assert!(
            errors.lines().all(expected),
            "unexpected CLI stderr: {errors}"
        );
    }
    fn save_transcript(&self) {
        if let Some(directory) = std::env::var_os("QUICKTHORN_IDENTITY_TRANSCRIPTS") {
            let mut text = self.transcript.join("\n");
            // All identity keys remain in the private sidecar, never in CLI output.
            // Redact opaque command authority from public execution transcripts.
            for key in ["token", "undo_token"] {
                let needle = format!("\"{key}\":\"");
                let mut offset = 0;
                while let Some(start) = text[offset..].find(&needle) {
                    let start = offset + start + needle.len();
                    let end = start + text[start..].find('"').unwrap();
                    text.replace_range(start..end, "<opaque>");
                    offset = start + "<opaque>".len();
                }
            }
            let owned = self.owned.to_string_lossy();
            let display = vpath(&self.owned);
            let plain = owned.strip_prefix(r"\\?\").unwrap_or(owned.as_ref());
            let slash = plain.replace('\\', "/");
            let relative = if slash.as_bytes().get(1) == Some(&b':') {
                &slash[2..]
            } else {
                slash.as_str()
            };
            for path in [
                owned.as_ref(),
                display.as_str(),
                plain,
                slash.as_str(),
                relative,
            ] {
                text = text
                    .replace(path, "<fixture>")
                    .replace(&path.replace('\\', "\\\\"), "<fixture>");
            }
            if let quickthorn_api::FavoriteTarget::Local { segments, .. } = local(&self.owned) {
                let prefix = serde_json::to_string(&segments).unwrap();
                text = text.replace(
                    prefix.strip_suffix(']').unwrap(),
                    r#"[{"kind":"text","value":"<fixture>"}"#,
                );
            }
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                PathBuf::from(directory).join(format!(
                    "{}-{}.log",
                    self.name,
                    std::env::consts::OS
                )),
                format!("{text}\n"),
            )
            .unwrap();
        }
    }
}
impl Drop for Live {
    fn drop(&mut self) {
        self.input.take();
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
            self.child.wait().unwrap();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(errors) = self.errors.take() {
            let _ = errors.join();
        }
        self.save_transcript();
    }
}

/// Owns exactly the real native trash item created by this fixture.
#[cfg(any(windows, target_os = "linux"))]
pub struct Trashed {
    original: PathBuf,
    identity: FolderIdentity,
    #[cfg(windows)]
    recycled: PathBuf,
    #[cfg(target_os = "linux")]
    receipt: quickthorn_platform::trash::TrashReceipt,
}
#[cfg(any(windows, target_os = "linux"))]
impl Trashed {
    pub fn new(original: &Path) -> Self {
        use quickthorn_platform::trash::{OsTrash, Trash};
        let identity = captured(original);
        let outcome = OsTrash::new().move_to_trash(original).unwrap();
        assert!(!original.exists());
        #[cfg(windows)]
        {
            assert!(matches!(
                outcome,
                quickthorn_platform::trash::TrashMoveOutcome::Restorable(_)
            ));
            let recycled = windows_recycled_path(original.parent().unwrap(), &identity);
            let result = Self {
                original: original.into(),
                identity,
                recycled,
            };
            result.verify();
            result
        }
        #[cfg(target_os = "linux")]
        {
            let quickthorn_platform::trash::TrashMoveOutcome::Restorable(receipt) = outcome else {
                panic!("Linux exact native receipt required: {outcome:?}")
            };
            let result = Self {
                original: original.into(),
                identity,
                receipt,
            };
            result.verify();
            result
        }
    }
    pub fn verify(&self) {
        assert!(!self.original.exists());
        #[cfg(windows)]
        {
            // Exact-ID lookup; never enumerate a user's bin to find our item.
            assert_eq!(
                windows_recycled_path(self.original.parent().unwrap(), &self.identity),
                self.recycled
            );
            let components: Vec<_> = self.recycled.components().collect();
            assert_eq!(components[0], self.original.components().next().unwrap());
            assert!(components[2]
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case("$Recycle.Bin"));
            assert_eq!(
                components.len(),
                5,
                "one owned directory directly in the real bin"
            );
            assert!(self
                .recycled
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("$R"));
            assert_eq!(captured(&self.recycled), self.identity);
            assert_eq!(
                fs::read(self.recycled.join("arrival.txt")).unwrap(),
                b"durable identity payload"
            );
            assert_eq!(fs::read(self.recycled.join("small.txt")).unwrap(), b"x");
            assert_eq!(
                fs::read(self.recycled.join("ignored.bin")).unwrap(),
                b"filtered out"
            );
        }
        #[cfg(target_os = "linux")]
        {
            use quickthorn_platform::trash::{OsTrash, Trash};
            assert_eq!(self.receipt.original_path(), self.original);
            OsTrash::new().validate_restore(&self.receipt).unwrap();
        }
    }
}
#[cfg(any(windows, target_os = "linux"))]
impl Drop for Trashed {
    fn drop(&mut self) {
        self.verify();
        #[cfg(windows)]
        {
            // The resolved absolute path was checked against the full saved ID,
            // real bin boundary and fixture witness. Remove only known files,
            // then the empty owned directory and its exact paired $I record.
            for file in ["arrival.txt", "small.txt", "ignored.bin"] {
                fs::remove_file(self.recycled.join(file)).unwrap();
            }
            fs::remove_dir(&self.recycled).unwrap();
            let name = self.recycled.file_name().unwrap().to_string_lossy();
            let metadata = self.recycled.with_file_name(format!("$I{}", &name[2..]));
            assert_eq!(metadata.parent(), self.recycled.parent());
            fs::remove_file(metadata).unwrap();
        }
        #[cfg(target_os = "linux")]
        {
            use quickthorn_platform::trash::{OsTrash, Trash};
            // Restore only the exact receipt returned for this random fixture.
            OsTrash::new().restore(&self.receipt).unwrap();
            assert_eq!(captured(&self.original), self.identity);
            assert_eq!(
                fs::read(self.original.join("arrival.txt")).unwrap(),
                b"durable identity payload"
            );
        }
    }
}

#[cfg(windows)]
fn windows_recycled_path(hint: &Path, identity: &FolderIdentity) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    // FILE_ID_DESCRIPTOR's union has 8-byte alignment and a 128-bit payload.
    #[repr(C)]
    struct Descriptor {
        size: u32,
        kind: i32,
        object: [u64; 2],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenFileById(
            volume: *mut std::ffi::c_void,
            id: *const Descriptor,
            access: u32,
            share: u32,
            security: *const std::ffi::c_void,
            flags: u32,
        ) -> *mut std::ffi::c_void;
        fn GetFinalPathNameByHandleW(
            handle: *mut std::ffi::c_void,
            path: *mut u16,
            len: u32,
            flags: u32,
        ) -> u32;
    }
    let volume = fs::OpenOptions::new()
        .read(true)
        .access_mode(0x80)
        .share_mode(7)
        .custom_flags(0x02000000)
        .open(hint)
        .unwrap();
    let bytes: [u8; 16] = identity.object().try_into().unwrap();
    let descriptor = Descriptor {
        size: std::mem::size_of::<Descriptor>() as u32,
        kind: 2,
        object: [
            u64::from_ne_bytes(bytes[..8].try_into().unwrap()),
            u64::from_ne_bytes(bytes[8..].try_into().unwrap()),
        ],
    };
    // SAFETY: live same-volume directory hint, exact descriptor, ordinary
    // shared access. The returned handle is owned by File and always closed.
    let handle = unsafe {
        OpenFileById(
            volume.as_raw_handle(),
            &descriptor,
            0x80,
            7,
            std::ptr::null(),
            0x02000000,
        )
    };
    assert_ne!(
        handle as isize,
        -1,
        "OpenFileById: {}",
        std::io::Error::last_os_error()
    );
    let item = unsafe { fs::File::from_raw_handle(handle) };
    let mut buffer = vec![0u16; 32768];
    // SAFETY: live owned handle and writable UTF-16 buffer of the given size.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            item.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    assert!(
        len > 0 && (len as usize) < buffer.len(),
        "native final-path failure"
    );
    PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len as usize]))
}
