//! Loopback-only servers with their own ephemeral certificate and in-memory tree.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use quickthorn_vfs::{RemoteOptions, RemoteProtocol};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Explicit,
    Implicit,
    Plain,
    Https,
    Http,
}
use Protocol::*;
type Tree = BTreeMap<String, Option<Vec<u8>>>;
struct State {
    tree: Mutex<Tree>,
    logins: AtomicUsize,
    stop: AtomicBool,
    protocol: Protocol,
    tls: Arc<ServerConfig>,
}
pub struct Server {
    state: Arc<State>,
    pub port: u16,
    cert: Vec<u8>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Server {
    pub fn start(protocol: Protocol) -> Self {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der())
                    .into(),
            )
            .unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State {
            tree: Mutex::new(Tree::from([("/".into(), None)])),
            logins: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            protocol,
            tls: Arc::new(tls),
        });
        let worker = state.clone();
        let thread = thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                if worker.stop.load(Ordering::Acquire) {
                    break;
                }
                let state = worker.clone();
                thread::spawn(move || {
                    let _ = socket.set_nodelay(true);
                    let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                    let _ = match protocol {
                        Http | Https => state.http(socket),
                        _ => state.ftp(socket),
                    };
                });
            }
        });
        Self {
            state,
            port,
            cert: cert.cert.der().to_vec(),
            thread: Some(thread),
        }
    }
    pub fn seed(&self, path: &str, data: &[u8]) {
        self.state
            .tree
            .lock()
            .unwrap()
            .insert(path.into(), Some(data.to_vec()));
    }
    pub fn logins(&self) -> usize {
        self.state.logins.load(Ordering::Relaxed)
    }
    pub fn options(&self) -> RemoteOptions {
        RemoteOptions {
            host: "127.0.0.1".into(),
            port: self.port,
            username: "alice".into(),
            password: "fixture".into(),
            root: "/".into(),
            protocol: match self.state.protocol {
                Explicit => RemoteProtocol::Ftps,
                Implicit => RemoteProtocol::Implicit,
                Plain => RemoteProtocol::Ftp,
                Https => RemoteProtocol::WebDav,
                Http => RemoteProtocol::Http,
            },
            trusted_cert: Some(self.cert.clone()),
            bearer: false,
        }
    }
}
trait Socket: Read + Write {
    fn close(&mut self) -> io::Result<()> {
        self.flush()
    }
}
impl Socket for TcpStream {}
impl Socket for StreamOwned<ServerConnection, TcpStream> {
    fn close(&mut self) -> io::Result<()> {
        // An empty MLSD has no write to drive the handshake.
        while self.conn.is_handshaking() {
            self.conn.complete_io(&mut self.sock)?;
        }
        self.conn.send_close_notify();
        self.flush()
    }
}
fn children<'a>(
    tree: &'a Tree,
    path: &'a str,
) -> impl Iterator<Item = (&'a str, &'a Option<Vec<u8>>)> {
    let prefix = format!("{}/", path.trim_end_matches('/'));
    tree.iter().filter_map(move |(key, value)| {
        let name = key.strip_prefix(&prefix)?;
        (!name.is_empty() && !name.contains('/')).then_some((name, value))
    })
}
fn move_tree(tree: &mut Tree, from: &str, to: &str) {
    let keys = tree
        .keys()
        .filter(|k| *k == from || k.starts_with(&format!("{from}/")))
        .cloned()
        .collect::<Vec<_>>();
    for key in keys {
        let value = tree.remove(&key).unwrap();
        tree.insert(format!("{to}{}", &key[from.len()..]), value);
    }
}
impl State {
    fn wrap(&self, s: TcpStream, tls: bool) -> Box<dyn Socket> {
        if tls {
            Box::new(StreamOwned::new(
                ServerConnection::new(self.tls.clone()).unwrap(),
                s,
            ))
        } else {
            Box::new(s)
        }
    }
    fn ftp(&self, s: TcpStream) -> io::Result<()> {
        let mut io = BufReader::new(self.wrap(s.try_clone()?, self.protocol == Implicit));
        io.get_mut().write_all(b"220 Ready\r\n")?;
        let mut passive = None;
        let mut from = String::new();
        let mut offset = 0;
        loop {
            let mut line = String::new();
            if io.read_line(&mut line)? == 0 {
                return Ok(());
            }
            let line = line.trim_end_matches(['\r', '\n']);
            let (cmd, path) = line.split_once(' ').unwrap_or((line, ""));
            let reply = match cmd {
                "AUTH" if self.protocol == Explicit => {
                    io.get_mut().write_all(b"234 TLS\r\n")?;
                    io = BufReader::new(self.wrap(s.try_clone()?, true));
                    continue;
                }
                "USER" => {
                    self.logins.fetch_add(1, Ordering::Relaxed);
                    "331 Password"
                }
                "PASS" if path == "fixture" => "230 OK",
                "PASS" => "530 Denied",
                "PBSZ" | "PROT" | "TYPE" | "OPTS" => "200 OK",
                "EPSV" => {
                    let l = TcpListener::bind(("127.0.0.1", 0))?;
                    write!(io.get_mut(), "229 (|||{}|)\r\n", l.local_addr()?.port())?;
                    passive = Some(l);
                    continue;
                }
                "REST" => {
                    offset = path.parse().unwrap();
                    "350 OK"
                }
                "RETR" | "MLSD" | "STOR" => {
                    if cmd != "STOR" && !self.tree.lock().unwrap().contains_key(path) {
                        io.get_mut().write_all(b"550 Missing\r\n")?;
                        continue;
                    }
                    let (data, _) = passive.take().unwrap().accept()?;
                    data.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
                    let mut data: Box<dyn Socket> = if self.protocol == Implicit {
                        // This server completes data TLS before its preliminary reply.
                        let mut tls = StreamOwned::new(
                            ServerConnection::new(self.tls.clone()).unwrap(),
                            data,
                        );
                        while tls.conn.is_handshaking() {
                            tls.conn.complete_io(&mut tls.sock)?;
                        }
                        Box::new(tls)
                    } else {
                        self.wrap(data, self.protocol != Plain)
                    };
                    io.get_mut().write_all(b"150 Opening\r\n")?;
                    if cmd == "STOR" {
                        let mut bytes = Vec::new();
                        data.read_to_end(&mut bytes)?;
                        self.tree.lock().unwrap().insert(path.into(), Some(bytes));
                    } else {
                        let tree = self.tree.lock().unwrap();
                        if cmd == "RETR" {
                            data.write_all(&tree[path].as_ref().unwrap()[offset..])?;
                        } else {
                            for (name, value) in children(&tree, path) {
                                write!(
                                    data,
                                    "type={};size={}; {}\r\n",
                                    if value.is_some() { "file" } else { "dir" },
                                    value.as_ref().map_or(0, Vec::len),
                                    name
                                )?;
                            }
                        }
                    }
                    data.close()?;
                    drop(data);
                    "226 Done"
                }
                "MKD" => {
                    self.tree.lock().unwrap().insert(path.into(), None);
                    "257 OK"
                }
                "RMD" | "DELE" => {
                    self.tree.lock().unwrap().remove(path);
                    "250 OK"
                }
                "RNFR" => {
                    from = path.into();
                    "350 OK"
                }
                "RNTO" => {
                    move_tree(&mut self.tree.lock().unwrap(), &from, path);
                    "250 OK"
                }
                _ => "502 Unsupported",
            };
            write!(io.get_mut(), "{reply}\r\n")?;
        }
    }
    fn http(&self, s: TcpStream) -> io::Result<()> {
        let mut io = BufReader::new(self.wrap(s, self.protocol == Https));
        let mut request = String::new();
        io.read_line(&mut request)?;
        let mut parts = request.split_whitespace();
        let (Some(method), Some(uri)) = (parts.next(), parts.next()) else {
            return Ok(());
        };
        let path = decode(uri);
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            io.read_line(&mut line)?;
            let Some((name, value)) = line.split_once(':') else {
                break;
            };
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        let mut body = vec![
            0;
            headers
                .get("content-length")
                .and_then(|n| n.parse().ok())
                .unwrap_or(0)
        ];
        io.read_exact(&mut body)?;
        let mut tree = self.tree.lock().unwrap();
        let mut out = vec![];
        let mut extra = String::new();
        self.logins.fetch_add(1, Ordering::Relaxed);
        let status = match method {
            _ if !matches!(
                headers.get("authorization").map(String::as_str),
                Some("Basic YWxpY2U6Zml4dHVyZQ==" | "Bearer fixture")
            ) =>
            {
                401
            }
            "MKCOL" => {
                tree.insert(path, None);
                201
            }
            "PUT" => {
                tree.insert(path, Some(body));
                201
            }
            _ if !tree.contains_key(&path) => 404,
            "PROPFIND" if self.protocol == Http && tree[&path].is_none() && !uri.ends_with('/') => {
                extra = format!("Location: {uri}/\r\n");
                301
            }
            "PROPFIND" => {
                let mut xml = String::from("<multistatus xmlns='DAV:'>");
                item(&mut xml, &path, &tree[&path]);
                if headers["depth"] == "1" {
                    for (name, value) in children(&tree, &path) {
                        item(
                            &mut xml,
                            &format!("{}/{name}", path.trim_end_matches('/')),
                            value,
                        );
                    }
                }
                xml.push_str("</multistatus>");
                out = xml.into_bytes();
                207
            }
            "GET" => {
                let bytes = tree[&path].as_ref().unwrap();
                if let Some(range) = headers.get("range") {
                    let start: usize = range[6..range.len() - 1].parse().unwrap();
                    extra = format!(
                        "Content-Range: bytes {start}-{}/{}\r\n",
                        bytes.len() - 1,
                        bytes.len()
                    );
                    out = bytes[start..].to_vec();
                    206
                } else {
                    out = bytes.clone();
                    200
                }
            }
            "DELETE" => {
                tree.retain(|k, _| *k != path && !k.starts_with(&format!("{path}/")));
                204
            }
            "MOVE" => {
                let dest = decode(
                    &headers["destination"]
                        .split('/')
                        .skip(3)
                        .collect::<Vec<_>>()
                        .join("/"),
                );
                if headers["overwrite"] == "F" && tree.contains_key(&dest) {
                    412
                } else {
                    move_tree(&mut tree, &path, &dest);
                    201
                }
            }
            _ => 405,
        };
        write!(
            io.get_mut(),
            "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n",
            out.len()
        )?;
        io.get_mut().write_all(&out)
    }
}
fn decode(s: &str) -> String {
    format!(
        "/{}",
        percent_decode_str(s.trim_matches('/'))
            .decode_utf8()
            .unwrap()
    )
}
fn item(xml: &mut String, path: &str, value: &Option<Vec<u8>>) {
    let href = path
        .split('/')
        .map(|s| utf8_percent_encode(s, NON_ALPHANUMERIC).to_string())
        .collect::<Vec<_>>()
        .join("/");
    let ty = if value.is_none() { "<collection/>" } else { "" };
    xml.push_str(&format!("<response><href>{href}</href><propstat><prop><resourcetype>{ty}</resourcetype><getcontentlength>{}</getcontentlength></prop><status>HTTP/1.1 200 OK</status></propstat></response>",value.as_ref().map_or(0,Vec::len)));
}
