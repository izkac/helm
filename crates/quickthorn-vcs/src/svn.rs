//! Read-only Subversion working-copy inspection.

use quick_xml::{events::Event, name::QName, Reader};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

mod status;
#[cfg(test)]
mod tests;
pub use status::{
    pane_changes, pane_status, scan, server_check, Change, PaneStatus, RepositoryStatus,
    ServerCheck, Status,
};

const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub enum Error {
    MissingExecutable,
    Io(io::Error),
    Command(String),
    AuthenticationFailed(String),
    Server(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingExecutable => formatter.write_str(
                "SVN is unavailable. In TortoiseSVN setup, select the command line client tools option.",
            ),
            Self::Io(error) => error.fmt(formatter),
            Self::Command(message) => write!(formatter, "SVN command failed: {message}"),
            Self::AuthenticationFailed(message) => {
                write!(formatter, "SVN authentication failed: {message}")
            }
            Self::Server(message) => write!(formatter, "SVN server check failed: {message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn installed() -> bool {
    executable().is_some()
}

pub fn discover(directory: &Path, cancel: &AtomicBool) -> Result<PathBuf, Error> {
    // The plain-text wc-root field uses the local code page on Windows.
    let args = ["info", "--xml"];
    let output = match run(directory, &args, cancel) {
        Err(Error::Command(message)) if message.contains(" W155010:") => {
            // Info for an unversioned folder fails even inside a working copy.
            let directory = directory.canonicalize()?;
            let root = directory
                .ancestors()
                .skip(1)
                .find(|path| path.join(".svn").join("wc.db").is_file())
                .ok_or(Error::Command(message))?;
            run(root, &args, cancel)?
        }
        result => result?,
    };
    let mut reader = Reader::from_reader(output.bytes.as_slice());
    loop {
        match reader.read_event().map_err(invalid_data)? {
            Event::Start(element) if element.name() == QName(b"wcroot-abspath") => {
                let root = read_xml_text(&mut reader, element.name())?;
                return Ok(std::fs::canonicalize(root)?);
            }
            Event::Eof => return Err(invalid_data("SVN info is missing the working-copy root")),
            _ => {}
        }
    }
}

fn executable() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let name = if cfg!(windows) { "svn.exe" } else { "svn" };
    std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(name))
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
}

fn run(directory: &Path, args: &[&str], cancel: &AtomicBool) -> Result<Output, Error> {
    let executable = executable().ok_or(Error::MissingExecutable)?;
    let mut command = Command::new(executable);
    command
        .current_dir(directory)
        .args(args)
        .args(["--non-interactive", "--no-auth-cache"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let deadline = Instant::now() + Duration::from_secs(30);
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "SVN scan cancelled",
            ))
        } else if Instant::now() >= deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SVN scan timed out",
            ))
        } else {
            Ok(())
        }
    };
    check()?;
    let (mut child, group) = quickthorn_platform::shell::spawn_background_process(&mut command)?;
    let result = (|| -> io::Result<_> {
        let stdout = spawn_reader(child.stdout.take().ok_or_else(missing_pipe)?, |pipe| {
            read_bounded(pipe, MAX_OUTPUT_BYTES)
        })?;
        let stderr = read_pipe(
            child.stderr.take().ok_or_else(missing_pipe)?,
            MAX_ERROR_BYTES,
        )?;
        let collect = |pipe: Receiver<io::Result<Output>>| loop {
            check()?;
            match pipe.recv_timeout(Duration::from_millis(10)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(missing_pipe()),
            }
        };
        // Drain both pipes before reaping the private process group leader.
        let output = collect(stdout)?;
        if output.truncated {
            return Ok((None, output));
        }
        let errors = collect(stderr)?;
        loop {
            check()?;
            if let Some(status) = child.try_wait()? {
                return Ok((Some((status, errors)), output));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    if matches!(&result, Ok((None, _)) | Err(_)) {
        let _ = group.terminate();
        let _ = child.kill();
        let _ = child.wait();
    }
    let (completed, output) = result?;
    if let Some((status, errors)) = completed {
        if !status.success() {
            let message = String::from_utf8_lossy(&errors.bytes);
            return Err(Error::Command(message.trim().to_owned()));
        }
    }
    Ok(output)
}

struct Output {
    bytes: Vec<u8>,
    truncated: bool,
}

fn read_bounded(pipe: impl Read, limit: usize) -> io::Result<Output> {
    let mut bytes = Vec::new();
    pipe.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    Ok(Output { bytes, truncated })
}

fn read_pipe(
    pipe: impl Read + Send + 'static,
    limit: usize,
) -> io::Result<Receiver<io::Result<Output>>> {
    spawn_reader(pipe, move |mut pipe| {
        let output = read_bounded(&mut pipe, limit)?;
        io::copy(&mut pipe, &mut io::sink())?;
        Ok(output)
    })
}

fn spawn_reader<R: Read + Send + 'static>(
    pipe: R,
    read: impl FnOnce(R) -> io::Result<Output> + Send + 'static,
) -> io::Result<Receiver<io::Result<Output>>> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("quickthorn-svn-output".into())
        .spawn(move || {
            let _ = send.send(read(pipe));
        })?;
    Ok(receive)
}

fn missing_pipe() -> io::Error {
    io::Error::other("Could not read SVN process output")
}

fn invalid_data(error: impl fmt::Display) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string()).into()
}

fn read_xml_text(reader: &mut Reader<&[u8]>, name: QName<'_>) -> Result<String, Error> {
    let text = reader.read_text(name).map_err(invalid_data)?;
    let decoded = text.decode().map_err(invalid_data)?;
    Ok(quick_xml::escape::unescape(&decoded)
        .map_err(invalid_data)?
        .into_owned())
}
