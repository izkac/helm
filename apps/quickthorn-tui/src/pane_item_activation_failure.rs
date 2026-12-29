//! file.activate refusals must reach the existing TUI status/error line.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::str::FromStr;

use crate::FeedOutcome;
use quickthorn_core::Chord;

#[test]
fn file_activate_typed_refusal_reaches_the_status_line_with_action() {
    let dir = tempfile::tempdir().expect("tempdir");
    let gone = dir.path().join("echo.pdf");
    std::fs::write(&gone, b"%PDF-echo").expect("seed file");
    let mut app = crate::test_support::open_isolated_app(dir.path());
    app.execute_command("cursor.last", serde_json::Value::Null)
        .expect("place cursor on the seeded file");
    std::fs::remove_file(&gone).expect("unlink so activation cannot map a path");

    let outcome = app.handle_chord(Chord::from_str("Enter").expect("Enter"));
    let message = match outcome {
        FeedOutcome::Failed { message } => message,
        other => panic!("file.activate must refuse on a missing path, got {other:?}"),
    };
    let action = "check the path and permissions, then retry";
    assert!(
        message.contains(action),
        "status line must include the typed action, got {message:?}"
    );
}
