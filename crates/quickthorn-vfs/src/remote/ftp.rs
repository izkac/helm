use super::*;
use regex::Regex;
use rustls::{pki_types::ServerName, ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::{
    io::{self as stdio, BufRead, BufReader},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::LazyLock,
};

pub(super) struct FtpProvider {
    options: RemoteOptions,
    tls: Arc<ClientConfig>,
}
enum Channel {
    Plain(TcpStream),
    Secure(Box<StreamOwned<ClientConnection, TcpStream>>),
}
impl Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> stdio::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Secure(s) => s.read(buf),
        }
    }
}
impl Write for Channel {
    fn write(&mut self, b: &[u8]) -> stdio::Result<usize> {
        match self {
            Self::Plain(s) => s.write(b),
            Self::Secure(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> stdio::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Secure(s) => s.flush(),
        }
    }
}
struct Control {
    stream: BufReader<Channel>,
    peer: SocketAddr,
}
fn socket(addr: SocketAddr) -> Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(io)?;
    s.set_read_timeout(Some(TIMEOUT)).map_err(io)?;
    s.set_write_timeout(Some(TIMEOUT)).map_err(io)?;
    s.set_nodelay(true).map_err(io)?;
    Ok(s)
}
fn malformed() -> VfsError {
    invalid("Invalid FTP response")
}
impl Control {
    fn reply(&mut self) -> Result<(u16, String)> {
        let mut line = String::new();
        let mut first = None;
        for _ in 0..128 {
            line.clear();
            (&mut self.stream)
                .take(8193)
                .read_line(&mut line)
                .map_err(io)?;
            if line.len() > 8192 || !line.ends_with('\n') {
                return Err(malformed());
            }
            let code = line.get(..3).and_then(|s| s.parse::<u16>().ok());
            if first.is_none() {
                first = Some(code.ok_or_else(malformed)?);
            }
            if code == first && line.as_bytes().get(3) == Some(&b' ') {
                return Ok((code.ok_or_else(malformed)?, line));
            }
        }
        Err(malformed())
    }
    fn send(&mut self, cmd: &str) -> Result<(u16, String)> {
        if cmd.contains(['\r', '\n', '\0']) {
            return Err(invalid("Invalid FTP command parameter"));
        }
        let s = self.stream.get_mut();
        write!(s, "{cmd}\r\n").map_err(io)?;
        s.flush().map_err(io)?;
        self.reply()
    }
    fn command(&mut self, cmd: &str, expected: &[u16]) -> Result<()> {
        let (code, _) = self.send(cmd)?;
        if expected.contains(&code) {
            Ok(())
        } else {
            Err(refusal(code))
        }
    }
    fn passive(&mut self) -> Result<TcpStream> {
        let (code, line) = self.send("EPSV")?;
        let port = if code == 229 {
            let text = parentheses(&line)?;
            let delimiter = text.chars().next().ok_or_else(malformed)?;
            text.split(delimiter)
                .nth(3)
                .and_then(|p| p.parse().ok())
                .ok_or_else(malformed)?
        } else {
            let (code, line) = self.send("PASV")?;
            if code != 227 {
                return Err(refusal(code));
            }
            let fields = parentheses(&line)?
                .split(',')
                .map(|s| s.trim().parse::<u8>())
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| malformed())?;
            let [_, _, _, _, a, b] = fields.as_slice() else {
                return Err(malformed());
            };
            u16::from_be_bytes([*a, *b])
        };
        // Never follow a server-supplied PASV host.
        socket(SocketAddr::new(self.peer.ip(), port))
    }
    fn complete(&mut self) -> Result<()> {
        let (code, _) = self.reply()?;
        if matches!(code, 226 | 250) {
            Ok(())
        } else {
            Err(refusal(code))
        }
    }
}
fn parentheses(s: &str) -> Result<&str> {
    s.split_once('(')
        .and_then(|(_, s)| s.split_once(')'))
        .map(|(s, _)| s)
        .ok_or_else(malformed)
}
fn refusal(code: u16) -> VfsError {
    match code {
        500..=504 => VfsError::Unsupported { op: "FTP command" },
        550 | 553 => VfsError::AccessDenied {
            path: "FTP resource".into(),
        },
        _ => VfsError::Io {
            message: format!("FTP request failed ({code})"),
        },
    }
}
impl FtpProvider {
    pub(super) fn new(o: RemoteOptions) -> Result<Self> {
        let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(cert) = &o.trusted_cert {
            roots
                .add(cert.clone().into())
                .map_err(|_| invalid("Invalid trust anchor"))?;
        }
        let tls = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            options: o,
            tls: Arc::new(tls),
        })
    }
    fn tls_error(&self) -> VfsError {
        VfsError::Tls {
            host: self.options.host.clone(),
            port: self.options.port,
        }
    }
    fn channel(&self, mut socket: TcpStream) -> Result<Channel> {
        if self.options.protocol == RemoteProtocol::Ftp {
            return Ok(Channel::Plain(socket));
        }
        let name = ServerName::try_from(self.options.host.clone()).map_err(|_| self.tls_error())?;
        let mut tls =
            ClientConnection::new(self.tls.clone(), name).map_err(|_| self.tls_error())?;
        tls.complete_io(&mut socket).map_err(|_| self.tls_error())?;
        Ok(Channel::Secure(Box::new(StreamOwned::new(tls, socket))))
    }
    fn session(&self) -> Result<Control> {
        let o = &self.options;
        let s = (o.host.as_str(), o.port)
            .to_socket_addrs()
            .map_err(io)?
            .find_map(|addr| socket(addr).ok())
            .ok_or_else(|| VfsError::Io {
                message: "Cannot connect to FTP server".into(),
            })?;
        let peer = s.peer_addr().map_err(io)?;
        let channel = if o.protocol == RemoteProtocol::Implicit {
            self.channel(s)?
        } else {
            Channel::Plain(s)
        };
        let mut c = Control {
            stream: BufReader::new(channel),
            peer,
        };
        if c.reply()?.0 != 220 {
            return Err(malformed());
        }
        if o.protocol == RemoteProtocol::Ftps {
            c.command("AUTH TLS", &[234])
                .map_err(|_| self.tls_error())?;
            let Channel::Plain(socket) = c.stream.into_inner() else {
                return Err(self.tls_error());
            };
            c.stream = BufReader::new(self.channel(socket)?);
        }
        let mut code = c.send(&format!("USER {}", o.username))?.0;
        if code == 331 {
            code = c.send(&format!("PASS {}", o.password))?.0;
        }
        if code == 530 {
            return Err(VfsError::AuthenticationFailed {
                host: o.host.clone(),
                port: o.port,
            });
        }
        if code != 230 {
            return Err(refusal(code));
        }
        if o.protocol != RemoteProtocol::Ftp {
            c.command("PBSZ 0", &[200])?;
            c.command("PROT P", &[200])?;
        }
        c.command("TYPE I", &[200])?;
        c.send("OPTS UTF8 ON")?;
        Ok(c)
    }
    fn transfer(&self, cmd: &str, offset: u64) -> Result<Transfer> {
        let mut control = self.session()?;
        let socket = control.passive()?;
        if offset > 0 {
            control.command(&format!("REST {offset}"), &[350])?
        }
        let data = if self.options.protocol == RemoteProtocol::Ftp {
            control.command(cmd, &[125, 150])?;
            Channel::Plain(socket)
        } else {
            // Servers may complete the data handshake before OR after 150.
            // A refused command must also interrupt a blocked handshake.
            let interrupt = socket.try_clone().map_err(io)?;
            std::thread::scope(|scope| {
                let handshake = std::thread::Builder::new()
                    .spawn_scoped(scope, || self.channel(socket))
                    .map_err(io)?;
                let accepted = control.command(cmd, &[125, 150]);
                if accepted.is_err() {
                    let _ = interrupt.shutdown(std::net::Shutdown::Both);
                }
                let result = handshake.join().map_err(|_| malformed())?;
                accepted?;
                result
            })?
        };
        Ok(Transfer {
            control,
            data: Some(data),
        })
    }
}
struct Transfer {
    control: Control,
    data: Option<Channel>,
}
impl Read for Transfer {
    fn read(&mut self, b: &mut [u8]) -> stdio::Result<usize> {
        let Some(data) = &mut self.data else {
            return Ok(0);
        };
        let n = data.read(b)?;
        if n == 0 && !b.is_empty() {
            self.data = None;
            self.control.complete().map_err(stdio::Error::other)?;
        }
        Ok(n)
    }
}
impl Transport for FtpProvider {
    fn list(&self, path: &str) -> Result<Vec<DirEntry>> {
        let (stream, machine) = match self.transfer(&format!("MLSD {path}"), 0) {
            Err(err @ (VfsError::Unsupported { .. } | VfsError::AccessDenied { .. })) => {
                match self.transfer(&format!("LIST {path}"), 0) {
                    Err(VfsError::Unsupported { .. }) => return Err(err),
                    legacy => (legacy?, false),
                }
            }
            other => (other?, true),
        };
        bounded(stream)?
            .lines()
            .filter_map(|line| entry(line, machine).transpose())
            .collect()
    }
    fn stat(&self, path: &str) -> Result<Metadata> {
        if path == "/" {
            self.session()?;
            return Ok(meta("", true, 0, None));
        }
        // FTP 550 can mean either a missing or an inaccessible folder.
        // Confirm absence from the nearest readable ancestor.
        let mut current = path;
        loop {
            let (parent, name) = current.rsplit_once('/').ok_or_else(malformed)?;
            match self.list(if parent.is_empty() { "/" } else { parent }) {
                Err(VfsError::AccessDenied { .. }) if !parent.is_empty() => current = parent,
                Err(e) => return Err(e),
                Ok(entries) => {
                    return match entries.into_iter().find(|e| e.name.as_os_str() == name) {
                        None => Err(VfsError::NotFound { path: path.into() }),
                        Some(entry) if current == path => Ok(entry.metadata),
                        Some(_) => Err(VfsError::AccessDenied { path: path.into() }),
                    }
                }
            }
        }
    }
    fn open(&self, path: &str, offset: u64) -> Result<Stream> {
        Ok(Box::new(self.transfer(&format!("RETR {path}"), offset)?))
    }
    fn put(&self, path: &str, mut file: File) -> Result<()> {
        let mut t = self.transfer(&format!("STOR {path}"), 0)?;
        let mut channel = t.data.take().ok_or_else(malformed)?;
        stdio::copy(&mut file, &mut channel).map_err(io)?;
        if let Channel::Secure(s) = &mut channel {
            s.conn.send_close_notify();
        }
        channel.flush().map_err(io)?;
        // Finish the TLS close exchange before dropping the data socket. On
        // Windows, closing with unread records can reset the peer mid-upload.
        if let Channel::Secure(s) = &mut channel {
            s.sock.shutdown(std::net::Shutdown::Write).map_err(io)?;
            match s.read(&mut [0]) {
                Ok(0) => (),
                Ok(_) => return Err(malformed()),
                Err(e) if e.kind() == stdio::ErrorKind::UnexpectedEof => (),
                Err(e) => return Err(io(e)),
            }
        }
        drop(channel);
        t.control.complete()
    }
    fn mkdir(&self, path: &str) -> Result<()> {
        self.session()?.command(&format!("MKD {path}"), &[250, 257])
    }
    fn remove(&self, path: &str, dir: bool) -> Result<()> {
        self.session()?.command(
            &format!("{} {path}", if dir { "RMD" } else { "DELE" }),
            &[250],
        )
    }
    fn rename(&self, from: &str, to: &str, _: bool) -> Result<()> {
        let mut c = self.session()?;
        c.command(&format!("RNFR {from}"), &[350])?;
        c.command(&format!("RNTO {to}"), &[250])
    }
}
pub(super) fn entry(line: &str, machine: bool) -> Result<Option<DirEntry>> {
    if line.is_empty() || (!machine && line.starts_with("total ")) {
        return Ok(None);
    }
    let mut symlink = false;
    let (name, dir, size, mtime) = if machine {
        let (facts, name) = line.split_once(' ').ok_or_else(malformed)?;
        let mut dir = None;
        let mut size = 0;
        let mut mtime = None;
        for pair in facts.split(';').filter(|s| !s.is_empty()) {
            let (key, value) = pair.split_once('=').ok_or_else(malformed)?;
            match key.to_ascii_lowercase().as_str() {
                "type" => match value.to_ascii_lowercase().as_str() {
                    "cdir" | "pdir" => return Ok(None),
                    "file" => dir = Some(false),
                    "dir" => dir = Some(true),
                    kind if kind.starts_with("os.unix=symlink")
                        || kind.starts_with("os.unix=slink") =>
                    {
                        symlink = true;
                        dir = Some(false);
                    }
                    _ => return Err(malformed()),
                },
                "modify" => {
                    mtime = chrono::NaiveDateTime::parse_from_str(
                        value.split('.').next().unwrap_or(""),
                        "%Y%m%d%H%M%S",
                    )
                    .ok()
                    .map(|d| d.and_utc().timestamp())
                }
                "size" => size = value.parse().map_err(|_| malformed())?,
                _ => {}
            }
        }
        (name, dir.ok_or_else(malformed)?, size, mtime)
    } else {
        static UNIX: LazyLock<Option<Regex>> = LazyLock::new(|| {
            Regex::new(r"^([dl-])\S+\s+\d+\s+\S+\s+\S+\s+(\d+)\s+\S+\s+\d+\s+\S+\s+(.+)$").ok()
        });
        static DOS: LazyLock<Option<Regex>> = LazyLock::new(|| {
            Regex::new(r"(?i)^\d{2}-\d{2}-\d{2,4}\s+\d+:\d+(?:AM|PM)?\s+(<DIR>|\d+)\s+(.+)$").ok()
        });
        if let Some(c) = UNIX.as_ref().and_then(|r| r.captures(line)) {
            symlink = &c[1] == "l";
            let name = c.get(3).ok_or_else(malformed)?.as_str();
            (
                if symlink {
                    name.split_once(" -> ").map_or(name, |(link, _)| link)
                } else {
                    name
                },
                &c[1] == "d",
                c[2].parse().map_err(|_| malformed())?,
                None,
            )
        } else if let Some(c) = DOS.as_ref().and_then(|r| r.captures(line)) {
            (
                c.get(2).ok_or_else(malformed)?.as_str(),
                c[1].eq_ignore_ascii_case("<dir>"),
                c[1].parse().unwrap_or(0),
                None,
            )
        } else {
            return Err(malformed());
        }
    };
    if matches!(name, "." | "..") {
        return Ok(None);
    }
    if !valid_segment(name) {
        return Err(malformed());
    }
    let mut metadata = meta(name, dir, size, mtime);
    if symlink {
        metadata.file_type = FileType::Symlink { target: None };
    }
    Ok(Some(DirEntry {
        name: name.into(),
        metadata,
    }))
}
