//! Real ShellState bootstrap and registered Begin consume host-owned trust.
#![allow(clippy::expect_used)]

use std::time::Duration;

use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::VPath;

use crate::support;

#[test]
fn tui_6_4_trust_context_real_shell_bootstrap_connects_with_pinned_path() {
    let server = FixtureServer::start(&[(
        "terminal-marker",
        FixtureNode::File(b"terminal owned trust bytes"),
    )]);
    let dir = tempfile::tempdir().expect("isolated stores");
    let known = dir.path().join("known_hosts");
    server.write_known_hosts(&known);
    let original = std::fs::read(&known).expect("trust bytes");
    let shell = support::open_isolated_with_known_hosts(dir.path(), &known);
    assert_eq!(shell.known_hosts_path(), Some(known.as_path()));
    // This assertion stops a missing bootstrap BEFORE any provider/default-path I/O.
    assert_eq!(
        shell.with_workspace(|ws, _, _| ws.connection_known_hosts_path().map(ToOwned::to_owned)),
        Some(known.clone()),
        "resolved TUI environment must attach the trusted default to Workspace"
    );
    shell.with_workspace_mut(|ws, registry| {
        registry.dispatch(ws, "connections.attempt.begin", serde_json::json!({
            "attempt": 681, "kind": "sftp", "host": server.addr().ip().to_string(),
            "port": server.addr().port(), "username": FIXTURE_USER, "password": FIXTURE_PASS,
        })).expect("ordinary registered Begin");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(681)
            .expect("terminal");
        let id = terminal.connection.as_ref().expect("pinned authentication");
        let location = ws
            .list_locations(false)
            .into_iter()
            .find(|location| &location.id == id)
            .expect("mounted");
        let mut marker = VPath::from_os_path(&location.root).expect("root");
        marker.push("terminal-marker".into());
        assert_eq!(
            ws.vfs_provider()
                .read(&marker)
                .expect("real read")
                .read_to_end()
                .expect("bytes"),
            b"terminal owned trust bytes"
        );
        assert!(!ws
            .connection_store()
            .expect("attached private store")
            .path()
            .exists());
    });
    assert_eq!(std::fs::read(&known).expect("unchanged trust"), original);
}
