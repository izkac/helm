use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_platform::editor::FakeEditor;
use ratatui::{backend::TestBackend, Terminal};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use super::App;
use crate::test_support::{open_isolated_app, open_isolated_app_with_settings};

fn press(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn screen(app: &mut App) -> String {
    let mut terminal = Terminal::new(TestBackend::new(100, 34)).expect("terminal");
    let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
    frame
        .buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn multi_rename_chord_loads_preset_previews_token_and_applies() {
    let root = tempfile::tempdir().expect("root");
    fs::write(root.path().join("alpha.txt"), b"alpha\x00body").expect("alpha fixture");
    fs::write(root.path().join("beta.txt"), b"beta\xffbody").expect("beta fixture");
    let mut app = open_isolated_app(root.path());
    app.dispatch_execute("select.all", serde_json::Value::Null)
        .expect("select files");
    app.dispatch_execute(
        "file.multi_rename.preset_save",
        serde_json::json!(quickthorn_api::MultiRenamePreset {
            name: "short".into(),
            rules: quickthorn_api::MultiRenameRulesSnapshot {
                mask: "[N1-2]_[C].[E]".into(),
                ..quickthorn_api::MultiRenameRulesSnapshot::default()
            }
        }),
    )
    .expect("save fixture preset");

    let _ = screen(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL));
    let initial = screen(&mut app);
    assert!(
        initial.contains("Multi-rename"),
        "Ctrl+M must open the rename screen: {initial}"
    );
    press(&mut app, KeyCode::F(2));
    assert!(
        screen(&mut app).contains("short"),
        "preset picker lists named rules"
    );
    press(&mut app, KeyCode::Enter);
    let preview = screen(&mut app);
    assert!(
        preview.contains("al_1.txt"),
        "preview expands the name slice: {preview}"
    );
    assert!(
        preview.contains("be_2.txt"),
        "preview expands the counter: {preview}"
    );
    press(&mut app, KeyCode::F(9));

    let deadline = Instant::now() + Duration::from_secs(30);
    let alpha = root.path().join("al_1.txt");
    let beta = root.path().join("be_2.txt");
    while (!alpha.exists() || !beta.exists()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!root.path().join("alpha.txt").exists());
    assert!(!root.path().join("beta.txt").exists());
    assert_eq!(fs::read(alpha).expect("renamed alpha"), b"alpha\x00body");
    assert_eq!(fs::read(beta).expect("renamed beta"), b"beta\xffbody");
}

#[test]
fn multi_rename_reloads_corrected_editor_names_before_apply() {
    let root = tempfile::tempdir().expect("root");
    let alpha = root.path().join("alpha.txt");
    let beta = root.path().join("beta.txt");
    fs::write(&alpha, b"alpha\x00body").expect("alpha fixture");
    fs::write(&beta, b"beta\xffbody").expect("beta fixture");
    let mut app = open_isolated_app_with_settings(
        root.path(),
        "version = 1\n[tools]\neditor = \"stub-editor\"\n",
    );
    let editor = Arc::new(FakeEditor::new());
    app.shell
        .with_workspace_mut(|ws, _| ws.set_editor_launcher(editor.clone()));
    app.dispatch_execute("select.all", serde_json::Value::Null)
        .expect("select files");
    let _ = screen(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL));
    press(&mut app, KeyCode::F(4));
    let launches = editor.launched();
    assert_eq!(launches.len(), 1, "F4 opened the names file");
    let path = PathBuf::from(launches[0].args.last().expect("names file"));
    assert_eq!(
        fs::read_to_string(&path).expect("exported names"),
        "alpha.txt\nbeta.txt\n"
    );

    fs::write(&path, "edited-alpha.txt\n").expect("write incomplete list");
    press(&mut app, KeyCode::F(5));
    press(&mut app, KeyCode::F(9));
    assert!(screen(&mut app).contains("Reload corrected names"));
    assert_eq!(fs::read(&alpha).expect("original alpha"), b"alpha\x00body");
    assert_eq!(fs::read(&beta).expect("original beta"), b"beta\xffbody");

    fs::write(&path, "edited-alpha.txt\nedited-beta.txt\n").expect("write corrected list");
    press(&mut app, KeyCode::F(5));
    assert!(screen(&mut app).contains("edited-beta.txt"));
    press(&mut app, KeyCode::F(9));
    let alpha = root.path().join("edited-alpha.txt");
    let beta = root.path().join("edited-beta.txt");
    let deadline = Instant::now() + Duration::from_secs(30);
    while (!alpha.exists() || !beta.exists()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(fs::read(alpha).expect("renamed alpha"), b"alpha\x00body");
    assert_eq!(fs::read(beta).expect("renamed beta"), b"beta\xffbody");
    assert!(!path.exists(), "applying releases the exported names file");
}

#[test]
fn multi_rename_token_picker_saves_and_deletes_presets_and_cancel_changes_nothing() {
    let root = tempfile::tempdir().expect("root");
    let alpha = root.path().join("alpha.txt");
    fs::write(&alpha, b"alpha\x00body").expect("alpha fixture");
    let mut app = open_isolated_app(root.path());
    app.dispatch_execute("select.all", serde_json::Value::Null)
        .expect("select files");
    let _ = screen(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL));

    press(&mut app, KeyCode::F(7));
    assert!(
        screen(&mut app).contains("[N1-5]"),
        "token picker lists slice tokens"
    );
    press(&mut app, KeyCode::Enter);
    for c in ".bak".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let preview = screen(&mut app);
    assert!(
        preview.contains("alpha.bak"),
        "token and literal text shape the preview: {preview}"
    );

    press(&mut app, KeyCode::F(3));
    for c in "mine".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::F(2));
    assert!(screen(&mut app).contains("mine"), "saved preset is listed");
    press(&mut app, KeyCode::Delete);
    assert!(
        screen(&mut app).contains("No saved presets"),
        "deleted preset is gone"
    );
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Esc);

    assert!(
        !screen(&mut app).contains("Multi-rename"),
        "Esc leaves the screen"
    );
    assert_eq!(fs::read(&alpha).expect("alpha untouched"), b"alpha\x00body");
    assert!(!root.path().join("alpha.bak").exists());
}
