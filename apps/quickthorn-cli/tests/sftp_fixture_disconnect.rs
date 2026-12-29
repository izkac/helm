//! SIGUSR1 on `quickthorn-cli sftp-fixture` must call `FixtureServer::disconnect_clients`
//! without stopping the accept loop (Phase 5 reconnect e2e control plane).
//!
//! Domain proof: an accepted TCP client sees EOF after the signal, and a fresh
//! connect to the same host/port still succeeds. A stub that only prints would
//! leave the first socket open.

// Drives the fixture with `kill -USR1`: Unix signals only.
#![cfg(unix)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Read as _;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

struct FixtureChild {
    child: Child,
    log_path: PathBuf,
    _workdir: tempfile::TempDir,
}

impl Drop for FixtureChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_fixture() -> (FixtureChild, String, u16) {
    let workdir = tempfile::tempdir().expect("workdir");
    let log_path = workdir.path().join("fixture.log");
    let log = std::fs::File::create(&log_path).expect("fixture log");
    let child = quickthorn_cli()
        .arg("sftp-fixture")
        .stdout(Stdio::from(log.try_clone().expect("clone log")))
        .stderr(Stdio::from(log))
        .spawn()
        .expect("spawn sftp-fixture");

    let mut fixture = FixtureChild {
        child,
        log_path,
        _workdir: workdir,
    };

    let deadline = Instant::now() + Duration::from_secs(30);
    let line = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for SFTP_FIXTURE ready line; log=\n{}",
            std::fs::read_to_string(&fixture.log_path).unwrap_or_default()
        );
        if let Some(line) = std::fs::read_to_string(&fixture.log_path)
            .unwrap_or_default()
            .lines()
            .find(|l| l.starts_with("SFTP_FIXTURE "))
            .map(str::to_owned)
        {
            break line;
        }
        if fixture.child.try_wait().expect("try_wait").is_some() {
            panic!(
                "sftp-fixture exited early; log=\n{}",
                std::fs::read_to_string(&fixture.log_path).unwrap_or_default()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let host = field(&line, "host=").expect("host=");
    let port: u16 = field(&line, "port=")
        .expect("port=")
        .parse()
        .expect("port u16");
    (fixture, host, port)
}

fn field(line: &str, key: &str) -> Option<String> {
    line.split_whitespace()
        .find_map(|tok| tok.strip_prefix(key).map(str::to_owned))
}

fn wait_log_contains(fixture: &FixtureChild, needle: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let log = std::fs::read_to_string(&fixture.log_path).unwrap_or_default();
        if log.lines().any(|l| l.contains(needle)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {needle:?} in fixture log:\n{log}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// SIGUSR1 must force-close accepted clients and leave the listener accepting.
#[test]
fn sftp_fixture_sigusr1_disconnects_clients_accept_loop_stays_up() {
    let (mut fixture, host, port) = start_fixture();
    let addr = format!("{host}:{port}");

    // Accepted TCP is tracked by the fixture before SSH handshake completes.
    // Wait for the SSH identification string so track() has definitely run.
    let mut victim = TcpStream::connect(&addr).expect("connect victim");
    victim
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    let mut banner = [0u8; 64];
    let n = victim
        .read(&mut banner)
        .expect("SSH banner before disconnect");
    assert!(n > 0, "fixture must send an SSH banner on accept");

    let pid = fixture.child.id();
    let status = Command::new("kill")
        .args(["-USR1", &pid.to_string()])
        .status()
        .expect("kill -USR1");
    assert!(status.success(), "kill -USR1 must succeed");

    wait_log_contains(&fixture, "SFTP_FIXTURE_DISCONNECT", Duration::from_secs(5));

    // Drain any bytes already buffered, then the shutdown half must surface
    // as EOF or a hard error — a print-only stub leaves the socket readable.
    victim
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("short read timeout");
    let mut saw_dead = false;
    let mut buf = [0u8; 256];
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match victim.read(&mut buf) {
            Ok(0) => {
                saw_dead = true;
                break;
            }
            Ok(_) => {}
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                // Still open and idle — not disconnected.
            }
            Err(_) => {
                saw_dead = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        saw_dead,
        "SIGUSR1 must shut down the accepted client socket; \
         a print-only stub would leave the connection open"
    );

    TcpStream::connect(&addr)
        .expect("fresh connect after SIGUSR1 must succeed — accept loop must stay up");

    // Keep `fixture` alive until assertions finish.
    let _ = fixture.child.try_wait();
}
