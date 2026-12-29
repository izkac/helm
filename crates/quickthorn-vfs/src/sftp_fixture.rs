//! Embedded SFTP fixture server for tests and CI (temp tree, no Docker).
//!
//! Serves a populated directory over SSH/SFTP on `127.0.0.1` with an ephemeral
//! port. Clients must set `insecure_accept_any_host_key` (or pin the exposed
//! host key into a known_hosts file). The fixture accepts password auth for
//! fixed credentials, and public-key auth for one key generated per server
//! ([`FixtureServer::client_key_path`], [`FixtureServer::start_agent`]).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;
use std::fs;
use std::io::{Read as _, Seek, SeekFrom, Write as _};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Msg, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, Status, StatusCode, Version,
};
use tempfile::TempDir;
use tokio::sync::Mutex;

use crate::{SftpConnectOptions, SftpProvider};

/// Fixture SSH username.
pub const FIXTURE_USER: &str = "quickthorn";
/// Signing in as this user never gets an answer, like a frozen server.
pub const FIXTURE_SILENT_USER: &str = "quickthorn-silent";
/// Fixture SSH password.
pub const FIXTURE_PASS: &str = "quickthorn-test-pass";
/// Passphrase of [`FixtureServer::encrypted_client_key_path`].
pub const FIXTURE_KEY_PASSPHRASE: &str = "quickthorn-test-passphrase";

/// Tracks accepted client TCP sockets so tests can force-close them without
/// tearing down the accept loop.
#[derive(Default)]
struct ClientRegistry {
    sockets: StdMutex<Vec<std::net::TcpStream>>,
}

impl ClientRegistry {
    fn track(&self, socket: std::net::TcpStream) {
        self.sockets.lock().expect("client registry").push(socket);
    }

    fn disconnect_all(&self) {
        let mut sockets = self.sockets.lock().expect("client registry");
        for socket in sockets.drain(..) {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Lets tests see and hold the transfer requests the server receives.
#[derive(Default)]
struct TransferProbe {
    /// File reads received so far.
    reads: AtomicUsize,
    /// Held by a test to keep every write unanswered.
    write_gate: StdMutex<()>,
}

/// Embedded SFTP server serving `root` on 127.0.0.1 with an ephemeral port.
pub struct FixtureServer {
    addr: SocketAddr,
    host_public_key: PublicKey,
    /// The one client key `auth_publickey` accepts.
    client_key: PrivateKey,
    /// Holds the client key files, outside the served tree.
    key_dir: TempDir,
    root: TempDir,
    clients: Arc<ClientRegistry>,
    /// Simulated POSIX mode bits on non-Unix hosts (where OS permissions do
    /// not carry full POSIX `0o7777` mode bits).
    #[cfg_attr(unix, allow(dead_code))]
    posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>>,
    probe: Arc<TransferProbe>,
    /// Signals the accept loop to stop permanently — see [`Self::stop_accepting`].
    stop_accept: Arc<tokio::sync::Notify>,
    join: std::thread::JoinHandle<()>,
}

impl FixtureServer {
    pub fn start(tree: &[(&str, FixtureNode)]) -> Self {
        let root = TempDir::new().expect("tempdir");
        populate_tree(root.path(), tree);

        let host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("host key");
        let host_public_key = host_key.public_key().clone();
        let client_key =
            PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("client key");
        let client_public_key = client_key.public_key().clone();
        let key_dir = TempDir::new().expect("key tempdir");

        let listener = std::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .expect("bind fixture");
        let addr = listener.local_addr().expect("local_addr");
        // Hand the std listener to tokio on a dedicated runtime thread.
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");

        let clients = Arc::new(ClientRegistry::default());
        let clients_for_loop = Arc::clone(&clients);
        let posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>> =
            Arc::new(StdMutex::new(HashMap::new()));
        let probe = Arc::<TransferProbe>::default();
        let server = FixtureSsh {
            root: root.path().to_path_buf(),
            client_key: client_public_key,
            posix_modes: Arc::clone(&posix_modes),
            probe: Arc::clone(&probe),
        };
        let stop_accept = Arc::new(tokio::sync::Notify::new());
        let stop_accept_for_loop = Arc::clone(&stop_accept);
        let join = std::thread::Builder::new()
            .name("quickthorn-sftp-fixture".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("fixture runtime");
                rt.block_on(async move {
                    let tokio_listener =
                        tokio::net::TcpListener::from_std(listener).expect("tokio listener");
                    run_fixture_server(
                        tokio_listener,
                        server,
                        host_key,
                        clients_for_loop,
                        stop_accept_for_loop,
                    )
                    .await;
                });
            })
            .expect("spawn fixture thread");

        // Wait until something accepts — poll by attempting a TCP connect.
        for _ in 0..100 {
            if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(20)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        Self {
            addr,
            host_public_key,
            client_key,
            key_dir,
            root,
            clients,
            posix_modes,
            probe,
            stop_accept,
            join,
        }
    }

    /// Bound address of the fixture listener.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Local filesystem root the fixture serves (for asserting staging orphans).
    pub fn root_path(&self) -> &Path {
        self.root.path()
    }

    /// Observe the POSIX mode bits (`0o7777`) for a fixture-relative path.
    ///
    /// On Unix this reads the real OS mode bits; on non-Unix hosts it returns
    /// the mode recorded by [`FsSftp::setstat`].
    pub fn posix_mode_of(&self, rel: &str) -> Option<u32> {
        let path = self.root.path().join(rel.trim_start_matches('/'));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::symlink_metadata(path).ok()?;
            Some(meta.permissions().mode() & 0o7777)
        }
        #[cfg(not(unix))]
        {
            let canon = path.canonicalize().ok()?;
            self.posix_modes
                .lock()
                .expect("posix_modes lock")
                .get(&canon)
                .copied()
        }
    }

    /// How many file reads the server has received.
    pub fn reads_received(&self) -> usize {
        self.probe.reads.load(Ordering::SeqCst)
    }

    /// Leave every write unanswered until the guard is dropped.
    pub fn hold_writes(&self) -> std::sync::MutexGuard<'_, ()> {
        self.probe.write_gate.lock().expect("write gate")
    }

    /// Server host public key (for known_hosts pinning tests).
    pub fn host_public_key(&self) -> &PublicKey {
        &self.host_public_key
    }

    /// An unencrypted private key file the fixture accepts for [`FIXTURE_USER`].
    pub fn client_key_path(&self) -> PathBuf {
        self.write_client_key("id_fixture", &self.client_key)
    }

    /// The same key, encrypted with [`FIXTURE_KEY_PASSPHRASE`].
    pub fn encrypted_client_key_path(&self) -> PathBuf {
        let encrypted = self
            .client_key
            .encrypt(&mut rand::rng(), FIXTURE_KEY_PASSPHRASE)
            .expect("encrypt client key");
        self.write_client_key("id_fixture_encrypted", &encrypted)
    }

    fn write_client_key(&self, name: &str, key: &PrivateKey) -> PathBuf {
        let path = self.key_dir.path().join(name);
        let text = key
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .expect("encode client key");
        fs::write(&path, text.as_bytes()).expect("write client key");
        path
    }

    /// Start an SSH agent that holds the accepted client key.
    pub fn start_agent(&self) -> FixtureAgent {
        FixtureAgent::start(&self.client_key)
    }

    /// Write an OpenSSH-format known_hosts line for this fixture into `path`.
    pub fn write_known_hosts(&self, path: &Path) {
        let host = self.addr.ip().to_string();
        let port = self.addr.port();
        let openssh = self
            .host_public_key
            .to_openssh()
            .expect("encode host public key");
        let line = if port == 22 {
            format!("{host} {openssh}\n")
        } else {
            format!("[{host}]:{port} {openssh}\n")
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("known_hosts parent");
        }
        let mut file = fs::File::create(path).expect("create known_hosts");
        file.write_all(line.as_bytes()).expect("write known_hosts");
    }

    /// Connect an [`SftpProvider`] with fixture credentials and remote root `/`.
    ///
    /// Uses `insecure_accept_any_host_key` — production callers must verify
    /// against known_hosts instead.
    pub fn connect_provider(&self) -> SftpProvider {
        SftpProvider::connect(SftpConnectOptions {
            host: self.addr.ip().to_string(),
            port: self.addr.port(),
            username: FIXTURE_USER.to_owned(),
            auth: crate::SftpAuth::Password(FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect SftpProvider")
    }

    /// Force-close all active SSH/SFTP client sessions without stopping the
    /// accept loop. The same host/port keeps accepting new connections.
    pub fn disconnect_clients(&self) {
        self.clients.disconnect_all();
    }

    /// Permanently stop accepting new connections (the accept loop itself
    /// exits) and kill every currently live client, so a subsequent
    /// reconnect-with-backoff against this same host/port genuinely
    /// exhausts instead of healing on its immediate first attempt —
    /// [`Self::disconnect_clients`] deliberately leaves the accept loop up
    /// (see its own doc comment / `sftp_fixture_disconnect_clients_kills_
    /// session_accept_loop_stays_up`); this is the other half, for tests
    /// that need a truly, permanently lost endpoint.
    pub fn stop_accepting(&self) {
        self.stop_accept.notify_one();
        // Wait for the loop to end first: a client it accepts in the meantime
        // would otherwise be kept open and never answered.
        while !self.join.is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.clients.disconnect_all();
    }
}

/// A throwaway SSH agent for tests: a Unix socket (named pipe on Windows)
/// serving the keys it was started with. Pass [`Self::socket`] as
/// `SftpAuth::Agent { socket }`, or as `SSH_AUTH_SOCK` to a child process.
pub struct FixtureAgent {
    socket: PathBuf,
    /// Keeps the Unix socket's directory alive.
    _dir: TempDir,
    _join: std::thread::JoinHandle<()>,
}

#[derive(Clone)]
struct AllowAll;
impl russh::keys::agent::server::Agent for AllowAll {}

impl FixtureAgent {
    /// Serve an agent holding `key`.
    pub fn start(key: &PrivateKey) -> Self {
        use russh::keys::agent::client::AgentClient;
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = TempDir::new().expect("agent tempdir");
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        #[cfg(windows)]
        let socket = PathBuf::from(format!(
            r"\\.\pipe\quickthorn-fixture-agent-{}-{id}",
            std::process::id()
        ));
        #[cfg(unix)]
        let socket = dir.path().join(format!("agent-{id}.sock"));

        let key = key.clone();
        let serve_socket = socket.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("quickthorn-fixture-agent".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("agent runtime");
                rt.block_on(async move {
                    #[cfg(windows)]
                    let listener = {
                        use tokio::net::windows::named_pipe::ServerOptions;
                        let name = serve_socket.clone();
                        let first = ServerOptions::new()
                            .first_pipe_instance(true)
                            .create(&name)
                            .expect("agent pipe");
                        Box::pin(futures::stream::unfold(first, move |server| {
                            let name = name.clone();
                            async move {
                                let connected = server.connect().await.map(|()| server);
                                let next = ServerOptions::new().create(&name).ok()?;
                                Some((connected, next))
                            }
                        }))
                    };
                    #[cfg(unix)]
                    let listener = {
                        let listener =
                            tokio::net::UnixListener::bind(&serve_socket).expect("agent socket");
                        Box::pin(futures::stream::unfold(listener, |listener| async move {
                            let accepted = listener.accept().await.map(|(stream, _)| stream);
                            Some((accepted, listener))
                        }))
                    };
                    let serving =
                        tokio::spawn(russh::keys::agent::server::serve(listener, AllowAll));
                    // The agent starts empty: load the key the way `ssh-add` does.
                    #[cfg(windows)]
                    let mut client = AgentClient::connect_named_pipe(&serve_socket)
                        .await
                        .expect("agent client");
                    #[cfg(unix)]
                    let mut client = AgentClient::connect_uds(&serve_socket)
                        .await
                        .expect("agent client");
                    client.add_identity(&key, &[]).await.expect("add identity");
                    drop(client);
                    let _ = ready_tx.send(());
                    let _ = serving.await;
                });
            })
            .expect("spawn agent thread");
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("fixture agent ready");
        Self {
            socket,
            _dir: dir,
            _join: join,
        }
    }

    /// The agent endpoint.
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

pub enum FixtureNode {
    /// Regular file with fixed bytes.
    File(&'static [u8]),
    /// Directory with child entries.
    Dir(&'static [(&'static str, FixtureNode)]),
}

pub fn populate_tree(base: &Path, tree: &[(&str, FixtureNode)]) {
    for (name, node) in tree {
        let path = base.join(name);
        match node {
            FixtureNode::File(bytes) => {
                fs::write(&path, bytes).expect("write fixture file");
            }
            FixtureNode::Dir(children) => {
                fs::create_dir(&path).expect("mkdir fixture");
                populate_tree(&path, children);
            }
        }
    }
}

// --- Fixture SSH + filesystem SFTP server ---------------------------------

async fn run_fixture_server(
    listener: tokio::net::TcpListener,
    mut server: FixtureSsh,
    host_key: PrivateKey,
    clients: Arc<ClientRegistry>,
    stop_accept: Arc<tokio::sync::Notify>,
) {
    let mut config = russh::server::Config::default();
    config.auth_rejection_time = Duration::from_secs(0);
    config.auth_rejection_time_initial = Some(Duration::from_secs(0));
    config.keys = vec![host_key];
    let config = Arc::new(config);
    loop {
        let (socket, _) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(v) => v,
                Err(_) => break,
            },
            () = stop_accept.notified() => break,
        };
        let config = Arc::clone(&config);
        let handler = server.new_client(Some(socket.peer_addr().ok().unwrap_or(addr_dummy())));
        // Duplicate the fd so disconnect_clients can shutdown the connection
        // while run_stream still owns the tokio half.
        let std_socket = socket.into_std().expect("sftp fixture socket into_std");
        // Answer at once, as OpenSSH does.
        let _ = std_socket.set_nodelay(true);
        let kill_socket = std_socket
            .try_clone()
            .expect("sftp fixture socket try_clone");
        std_socket
            .set_nonblocking(true)
            .expect("sftp fixture socket nonblocking");
        let socket = tokio::net::TcpStream::from_std(std_socket).expect("tokio socket");
        clients.track(kill_socket);
        tokio::spawn(async move {
            let _ = russh::server::run_stream(config, socket, handler).await;
        });
    }
}

fn addr_dummy() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, 0))
}

#[derive(Clone)]
struct FixtureSsh {
    root: PathBuf,
    client_key: PublicKey,
    posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>>,
    probe: Arc<TransferProbe>,
}

impl russh::server::Server for FixtureSsh {
    type Handler = FixtureSshSession;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        FixtureSshSession {
            root: self.root.clone(),
            client_key: self.client_key.clone(),
            posix_modes: Arc::clone(&self.posix_modes),
            probe: Arc::clone(&self.probe),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

struct FixtureSshSession {
    root: PathBuf,
    client_key: PublicKey,
    posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>>,
    probe: Arc<TransferProbe>,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
}

impl FixtureSshSession {
    async fn take_channel(&mut self, id: ChannelId) -> Channel<Msg> {
        self.channels
            .lock()
            .await
            .remove(&id)
            .expect("channel for subsystem")
    }
}

impl russh::server::Handler for FixtureSshSession {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == FIXTURE_SILENT_USER {
            std::future::pending::<()>().await;
        }
        if user == FIXTURE_USER && password == FIXTURE_PASS {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if user == FIXTURE_USER && key.public_key.key_data() == self.client_key.key_data() {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.close(channel)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name == "sftp" {
            let channel = self.take_channel(channel_id).await;
            let sftp = FsSftp::new(
                self.root.clone(),
                Arc::clone(&self.posix_modes),
                Arc::clone(&self.probe),
            );
            session.channel_success(channel_id)?;
            russh_sftp::server::run(channel.into_stream(), sftp).await;
        } else {
            session.channel_failure(channel_id)?;
        }
        Ok(())
    }
}

struct FsSftp {
    // Protocol-only links keep the draft-order fixture independent of host
    // privileges. Never resolve a supplied target on the test machine.
    links: HashMap<String, String>,
    root: PathBuf,
    next_id: AtomicU16,
    files: HashMap<String, fs::File>,
    dirs: HashMap<String, DirHandle>,
    #[cfg_attr(unix, allow(dead_code))]
    posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>>,
    probe: Arc<TransferProbe>,
}

struct DirHandle {
    entries: Vec<File>,
    sent: bool,
}

impl FsSftp {
    fn new(
        root: PathBuf,
        posix_modes: Arc<StdMutex<HashMap<PathBuf, u32>>>,
        probe: Arc<TransferProbe>,
    ) -> Self {
        Self {
            root,
            links: HashMap::new(),
            next_id: AtomicU16::new(1),
            files: HashMap::new(),
            dirs: HashMap::new(),
            posix_modes,
            probe,
        }
    }

    fn alloc_handle(&self, kind: &str) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{kind}-{id}")
    }

    /// Resolve `path` within `self.root` without following a final-component
    /// symlink, matching `lstat(2)` semantics.
    fn resolve_no_follow(&self, path: &str) -> Result<PathBuf, StatusCode> {
        let trimmed = path.trim_start_matches('/');
        let mut segments: Vec<&str> = Vec::new();
        if !trimmed.is_empty() {
            for seg in trimmed.split('/') {
                if seg.is_empty() || seg == "." {
                    continue;
                }
                if seg == ".." {
                    return Err(StatusCode::PermissionDenied);
                }
                segments.push(seg);
            }
        }
        let root = self.root.canonicalize().map_err(|_| StatusCode::Failure)?;
        let Some((leaf, parent_segments)) = segments.split_last() else {
            return Ok(root);
        };
        let mut parent = self.root.clone();
        for seg in parent_segments {
            parent.push(seg);
        }
        let canon_parent = parent.canonicalize().map_err(map_io)?;
        if !canon_parent.starts_with(&root) {
            return Err(StatusCode::PermissionDenied);
        }
        Ok(canon_parent.join(leaf))
    }

    fn resolve(&self, path: &str) -> Result<PathBuf, StatusCode> {
        let trimmed = path.trim_start_matches('/');
        let mut out = self.root.clone();
        if !trimmed.is_empty() {
            for seg in trimmed.split('/') {
                if seg.is_empty() || seg == "." {
                    continue;
                }
                if seg == ".." {
                    return Err(StatusCode::PermissionDenied);
                }
                out.push(seg);
            }
        }
        let root = self.root.canonicalize().map_err(|_| StatusCode::Failure)?;
        match out.canonicalize() {
            Ok(canon) => {
                if canon.starts_with(&root) {
                    Ok(canon)
                } else {
                    Err(StatusCode::PermissionDenied)
                }
            }
            Err(_) => {
                // Path may not exist yet — still reject escape via lexical check.
                if out.starts_with(&self.root) {
                    Ok(out)
                } else {
                    Err(StatusCode::PermissionDenied)
                }
            }
        }
    }

    fn attrs_for(&self, path: Option<&Path>, meta: &fs::Metadata) -> FileAttributes {
        let mut attrs = FileAttributes::from(meta);
        if meta.file_type().is_symlink() {
            // Clear the S_IFMT type bits before setting S_IFLNK (0o120000):
            // `S_IFLNK` shares bit 0o100000 with `S_IFREG`, so calling
            // `set_regular(false)` after `set_symlink(true)` turns it into
            // `S_IFCHR` (0o020000).
            let mode_bits = attrs.permissions.unwrap_or(0o777) & 0o7777;
            attrs.permissions = Some(0o120_000 | mode_bits);
        }
        #[cfg(not(unix))]
        if let Some(real) = path {
            if let Some(&mode) = self.posix_modes.lock().expect("posix_modes lock").get(real) {
                let file_type_bits = attrs.permissions.unwrap_or_else(|| {
                    if meta.file_type().is_symlink() {
                        0o120_000
                    } else if meta.is_dir() {
                        0o040_000
                    } else {
                        0o100_000
                    }
                }) & !0o7777;
                attrs.permissions = Some(file_type_bits | (mode & 0o7777));
            }
        }
        #[cfg(unix)]
        let _ = path;
        attrs
    }

    fn ok(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        }
    }
}

impl russh_sftp::server::Handler for FsSftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(
        &mut self,
        _version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }

    async fn close(&mut self, id: u32, handle: String) -> Result<Status, Self::Error> {
        self.files.remove(&handle);
        self.dirs.remove(&handle);
        Ok(Self::ok(id))
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        let real = self.resolve(&path)?;
        let meta = fs::symlink_metadata(&real).map_err(map_io)?;
        if !meta.is_dir() {
            return Err(StatusCode::Failure);
        }
        // OpenSSH emits "." / ".." on every readdir; do the same so CI catches
        // clients that treat those as real children (e.g. empty-dir Single delete).
        let dir_attrs = self.attrs_for(Some(&real), &meta);
        let mut entries = vec![
            File::new(".", dir_attrs.clone()),
            File::new("..", dir_attrs),
        ];
        for ent in fs::read_dir(&real).map_err(map_io)? {
            let ent = ent.map_err(map_io)?;
            let name = ent.file_name().to_string_lossy().into_owned();
            let ent_path = ent.path().canonicalize().unwrap_or_else(|_| ent.path());
            let meta = ent.metadata().map_err(map_io)?;
            entries.push(File::new(name, self.attrs_for(Some(&ent_path), &meta)));
        }
        let handle = self.alloc_handle("dir");
        self.dirs.insert(
            handle.clone(),
            DirHandle {
                entries,
                sent: false,
            },
        );
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: String) -> Result<Name, Self::Error> {
        let dir = self.dirs.get_mut(&handle).ok_or(StatusCode::Failure)?;
        if dir.sent {
            return Err(StatusCode::Eof);
        }
        dir.sent = true;
        Ok(Name {
            id,
            files: std::mem::take(&mut dir.entries),
        })
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let real = self.resolve(&path)?;
        let root = self.root.canonicalize().map_err(|_| StatusCode::Failure)?;
        let rel = if real == root {
            "/".to_owned()
        } else {
            let stripped = real.strip_prefix(&root).map_err(|_| StatusCode::Failure)?;
            format!("/{}", stripped.to_string_lossy().replace('\\', "/"))
        };
        Ok(Name {
            id,
            files: vec![File::dummy(rel)],
        })
    }

    async fn lstat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let real = self.resolve_no_follow(&path)?;
        if let Some(target) = self.links.get(&path) {
            let mut attrs = FileAttributes::empty();
            attrs.permissions = Some(0o120_777);
            attrs.size = Some(target.len() as u64);
            return Ok(Attrs { id, attrs });
        }
        let meta = fs::symlink_metadata(&real).map_err(map_io)?;
        Ok(Attrs {
            id,
            attrs: self.attrs_for(Some(&real), &meta),
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let real = self.resolve(&path)?;
        let meta = fs::metadata(&real).map_err(map_io)?;
        Ok(Attrs {
            id,
            attrs: self.attrs_for(Some(&real), &meta),
        })
    }

    async fn fstat(&mut self, id: u32, handle: String) -> Result<Attrs, Self::Error> {
        let file = self.files.get(&handle).ok_or(StatusCode::Failure)?;
        let meta = file.metadata().map_err(map_io)?;
        Ok(Attrs {
            id,
            attrs: self.attrs_for(None, &meta),
        })
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: String,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let real = self.resolve(&path)?;
        fs::symlink_metadata(&real).map_err(map_io)?;

        if attrs.atime.is_some() || attrs.mtime.is_some() {
            quickthorn_platform::file_attrs::set_times(
                &real,
                attrs.atime.map(i64::from),
                attrs.mtime.map(i64::from),
            )
            .map_err(map_io)?;
        }

        if let Some(perms) = attrs.permissions {
            let mode = perms & 0o7777;
            #[cfg(unix)]
            {
                quickthorn_platform::file_attrs::set_posix_mode(&real, mode).map_err(map_io)?;
            }
            #[cfg(not(unix))]
            {
                self.posix_modes
                    .lock()
                    .expect("posix_modes lock")
                    .insert(real, mode);
            }
        }

        Ok(Self::ok(id))
    }

    async fn open(
        &mut self,
        id: u32,
        filename: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let real = self.resolve(&filename)?;
        match fs::symlink_metadata(&real) {
            Ok(meta) if meta.is_dir() => return Err(StatusCode::Failure),
            Ok(_) => {}
            Err(err) if pflags.contains(OpenFlags::CREATE) => {
                // Path may be created below; only fail closed on permission.
                if err.kind() == std::io::ErrorKind::PermissionDenied {
                    return Err(StatusCode::PermissionDenied);
                }
            }
            Err(err) => return Err(map_io(err)),
        }

        let file = if pflags.contains(OpenFlags::WRITE)
            || pflags.contains(OpenFlags::CREATE)
            || pflags.contains(OpenFlags::TRUNCATE)
            || pflags.contains(OpenFlags::APPEND)
        {
            let options = fs::OpenOptions::from(pflags);
            options.open(&real).map_err(map_io)?
        } else if pflags.contains(OpenFlags::READ) {
            fs::File::open(&real).map_err(map_io)?
        } else {
            return Err(StatusCode::PermissionDenied);
        };

        let handle = self.alloc_handle("file");
        self.files.insert(handle.clone(), file);
        Ok(Handle { id, handle })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        self.probe.reads.fetch_add(1, Ordering::SeqCst);
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset)).map_err(map_io)?;
        let mut buf = vec![0u8; len as usize];
        let n = file.read(&mut buf).map_err(map_io)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        buf.truncate(n);
        Ok(Data { id, data: buf })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        drop(self.probe.write_gate.lock());
        let file = self.files.get_mut(&handle).ok_or(StatusCode::Failure)?;
        file.seek(SeekFrom::Start(offset)).map_err(map_io)?;
        file.write_all(&data).map_err(map_io)?;
        Ok(Self::ok(id))
    }

    async fn symlink(
        &mut self,
        id: u32,
        linkpath: String,
        targetpath: String,
    ) -> Result<Status, Self::Error> {
        let path = self.resolve_no_follow(&linkpath)?;
        if fs::symlink_metadata(path).is_ok() || self.links.contains_key(&linkpath) {
            return Err(StatusCode::Failure);
        }
        self.links.insert(linkpath, targetpath);
        Ok(Self::ok(id))
    }

    async fn readlink(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let text = self.links.get(&path).ok_or(StatusCode::NoSuchFile)?;
        Ok(Name {
            id,
            files: vec![File::dummy(text.clone())],
        })
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: String,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let real = self.resolve(&path)?;
        fs::create_dir(&real).map_err(map_io)?;
        Ok(Self::ok(id))
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        if self.links.remove(&filename).is_some() {
            return Ok(Self::ok(id));
        }
        let real = self.resolve(&filename)?;
        fs::remove_file(&real).map_err(map_io)?;
        Ok(Self::ok(id))
    }

    async fn rmdir(&mut self, id: u32, path: String) -> Result<Status, Self::Error> {
        let real = self.resolve(&path)?;
        fs::remove_dir(&real).map_err(map_io)?;
        Ok(Self::ok(id))
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let from = self.resolve(&oldpath)?;
        let to = self.resolve(&newpath)?;
        fs::rename(&from, &to).map_err(map_io)?;
        // The simulated permissions move with the file.
        #[cfg(not(unix))]
        {
            let mut modes = self.posix_modes.lock().expect("posix_modes lock");
            if let Some(mode) = modes.remove(&from) {
                modes.insert(to.canonicalize().map_err(map_io)?, mode);
            }
        }
        Ok(Self::ok(id))
    }
}

fn map_io(err: std::io::Error) -> StatusCode {
    match err.kind() {
        std::io::ErrorKind::NotFound => StatusCode::NoSuchFile,
        std::io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
        std::io::ErrorKind::AlreadyExists => StatusCode::Failure,
        std::io::ErrorKind::DirectoryNotEmpty => StatusCode::Failure,
        _ => StatusCode::Failure,
    }
}
