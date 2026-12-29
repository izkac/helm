//! Product proof through the real scripted CLI, including literal native argv.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use serde_json::{json, Value};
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
    fn start(root: &std::path::Path, session: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["workspace", "--root"])
            .arg(root)
            .arg("--session-store")
            .arg(session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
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
    fn prepare(&mut self, purpose: &str) -> u64 {
        // `cursor.first` lands on the parent entry, which is never exported.
        self.write("exec cursor.first\nexec cursor.down\nquery export left");
        let export = self.read("export: ");
        self.write(&format!("command {}",json!({"PrepareFileTool":{"purpose":purpose,"source":{"source_id":export["source_id"],"pane":export["pane"],"tab":export["tab"],"generation":export["generation"],"fallback_index":null}}})));
        self.read("result: ")["FileToolStarted"]["request_id"]
            .as_u64()
            .unwrap()
    }
    fn wait(&mut self, id: u64) -> Value {
        self.write(&format!("wait-file-tool {id}"));
        self.read("result: ")["FileTool"].clone()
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

#[test]
fn desktop_file_tools_cli_properties_report_actual_metadata() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("exact ü & name.txt"), b"actual metadata").unwrap();
    let config = tempfile::tempdir().unwrap();
    let mut cli = Cli::start(root.path(), &config.path().join("session.toml"));
    let id = cli.prepare("Properties");
    let result = cli.wait(id);
    assert_eq!(result["rows"][0]["file"]["name"], "exact ü & name.txt");
    assert_eq!(result["rows"][0]["metadata"]["size"], 15);
    assert_eq!(result["state"], "Ready");
    cli.finish();
}

#[cfg(unix)]
#[test]
fn desktop_file_tools_cli_launch_uses_exact_argv_and_releases_protocol_stdio() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let name = "quotes '\" & $() ; ü\n.txt";
    std::fs::write(root.path().join(name), b"launch me").unwrap();
    let config = tempfile::tempdir().unwrap();
    let program = config.path().join("application");
    // The target filename is only expanded as "$@", never interpreted as code.
    // Record beside the executable so no test-only launch arguments are needed.
    std::fs::write(&program,b"#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$0.args\"\nread ignored\nprintf 'done' > \"$0.done\"\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut cli = Cli::start(root.path(), &config.path().join("session.toml"));
    let id = cli.prepare("OpenWith");
    assert_eq!(cli.wait(id)["state"], "Ready");
    cli.write(&format!(
        "command {}",
        json!({"LaunchApplication":{"request_id":id,"application":{"Executable":{"path":program}}}})
    ));
    assert_eq!(cli.wait(id)["state"], "Launched");
    // The application must finish its read while CLI stdin is still open.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !config.path().join("application.done").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "application inherited CLI stdin"
        );
        std::thread::yield_now();
    }
    // Canonical: the launched path is the provider's (`/private/var/…` on macOS).
    let mut expected = root
        .path()
        .canonicalize()
        .unwrap()
        .join(name)
        .as_os_str()
        .as_encoded_bytes()
        .to_vec();
    expected.push(0);
    assert_eq!(
        std::fs::read(config.path().join("application.args")).unwrap(),
        expected
    );
    cli.finish();
}
