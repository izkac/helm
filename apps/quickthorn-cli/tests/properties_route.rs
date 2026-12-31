//! The Properties route is answerable from the CLI, with no desktop session.
//!
//! Runtime caller: `query properties-route <pane>` in the scripted workspace
//! session — the same directive shape `query export <pane>` uses, over
//! `Query::PropertiesRoute`. Asking must decide and report, never open.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

struct Cli {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}
impl Cli {
    /// A scripted workspace over `root`. `bus` replaces the session-bus
    /// address the platform route probes, so the answer does not depend on
    /// whatever desktop happens to be running the test.
    fn start(root: &std::path::Path, session: &std::path::Path, bus: Option<&str>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .args(["workspace", "--root"])
            .arg(root)
            .arg("--session-store")
            .arg(session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match bus {
            Some(address) => command.env("DBUS_SESSION_BUS_ADDRESS", address),
            None => command.env_remove("DBUS_SESSION_BUS_ADDRESS"),
        };
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }
    fn write(&mut self, text: &str) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{text}").unwrap();
        input.flush().unwrap();
    }
    fn read(&mut self, prefix: &str) -> Value {
        loop {
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "CLI exited before {prefix}"
            );
            if let Some(json) = line.strip_prefix(prefix) {
                return serde_json::from_str(json).unwrap();
            }
        }
    }
    fn route(&mut self) -> Value {
        self.write("query properties-route left");
        self.read("properties-route: ")
    }
    fn finish(mut self) {
        self.input.take();
        let mut remaining = String::new();
        std::io::Read::read_to_string(&mut self.output, &mut remaining).unwrap();
        let result = self.child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

/// The route decision and its reason, with no desktop session and no dialog:
/// the whole set is larger than the system dialog's item bound, so the answer
/// is the fallback and it says which bound refused.
#[test]
fn the_cli_reports_a_bounded_fallback_route_and_its_reason() {
    let root = tempfile::tempdir().unwrap();
    let cap = quickthorn_platform::file_properties::MAX_ITEMS;
    for index in 0..=cap {
        std::fs::write(root.path().join(format!("file{index}.txt")), b"x").unwrap();
    }
    let config = tempfile::tempdir().unwrap();
    let mut cli = Cli::start(root.path(), &config.path().join("session.toml"), None);
    cli.write("exec select.all");

    let route = cli.route();

    assert_eq!(route["route"], "Fallback");
    let reason = route["reason"].as_str().expect("a fallback states why");
    assert!(reason.contains(&cap.to_string()), "{reason:?}");
    assert_eq!(route["paths"].as_array().map(Vec::len), Some(0));
    // Asking twice answers twice: the question has no side effect to spend.
    assert_eq!(cli.route(), route);
    cli.finish();
}

/// Linux only: an unreachable session bus is a route this system does not
/// have, and the CLI says so instead of claiming the system dialog.
#[cfg(target_os = "linux")]
#[test]
fn the_cli_reports_an_unreachable_system_route_rather_than_promising_it() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("exact ü & name.txt"), b"local").unwrap();
    let config = tempfile::tempdir().unwrap();
    let mut cli = Cli::start(
        root.path(),
        &config.path().join("session.toml"),
        Some("unix:path=/nonexistent/quickthorn-properties-route-test"),
    );
    // The first row is `..`.
    cli.write("exec cursor.last");

    let route = cli.route();

    assert_eq!(route["route"], "Fallback");
    let reason = route["reason"].as_str().expect("a fallback states why");
    assert!(
        reason.starts_with("System dialog unavailable for these files"),
        "{reason:?}"
    );
    assert_eq!(route["paths"].as_array().map(Vec::len), Some(0));
    cli.finish();
}
