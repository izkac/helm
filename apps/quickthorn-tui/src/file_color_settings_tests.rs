use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{FileColorRulesResult, FileColorSlot};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::path::Path;

const STARTING_RULES: &str = r#"version = 1
[[rule]]
id = "reports"
name = "Reports"
color = "green"
extensions = ["txt"]
"#;

fn press(app: &mut App, key: KeyCode) {
    app.handle_key(KeyEvent::from(key));
}

fn ctrl(app: &mut App, key: char) {
    app.handle_key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL));
}

fn type_text(app: &mut App, value: &str) {
    for ch in value.chars() {
        press(app, KeyCode::Char(ch));
    }
}

fn screen(app: &mut App) -> String {
    screen_buffer(app)
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn screen_buffer(app: &mut App) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.render(&mut terminal).unwrap();
    terminal.backend().buffer().clone()
}

fn open_editor(app: &mut App) {
    app.open_settings().unwrap();
    type_text(app, "file colors");
    press(app, KeyCode::Down);
    press(app, KeyCode::Enter);
}

fn type_archive_rule(app: &mut App) {
    press(app, KeyCode::Char('a'));
    type_text(app, "Archives");
    press(app, KeyCode::Down);
    ctrl(app, 'u');
    type_text(app, "orange");
    press(app, KeyCode::Down);
    press(app, KeyCode::Down);
    type_text(app, "zip");
}

fn rules(app: &App) -> FileColorRulesResult {
    app.shell.with_workspace(|ws, reg, km| {
        let QueryResult::FileColorRules(result) =
            handle_query(Some(ws), reg, km, Query::FileColorRules).unwrap()
        else {
            panic!("expected the saved file colours snapshot");
        };
        result
    })
}

fn open_with_store(root: &Path, path: &Path) -> crate::test_support::IsolatedApp {
    let app = crate::test_support::open_isolated_app(root);
    app.shell.with_workspace_mut(|ws, _| {
        ws.set_file_color_store(quickthorn_core::file_colors::FileColorStore::at(path));
    });
    app
}

#[test]
fn file_color_settings_previews_valid_draft_and_saves_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("listing");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("backup.zip"), b"zip").unwrap();
    let path = dir.path().join("file-colors.toml");
    std::fs::write(&path, STARTING_RULES).unwrap();
    let mut app = open_with_store(&root, &path);
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !screen(&mut app).contains("backup.zip") {
        assert!(
            std::time::Instant::now() < settle_by,
            "listing fixture did not settle"
        );
        std::thread::yield_now();
    }
    open_editor(&mut app);
    let text = screen(&mut app);
    assert!(text.contains("Reports") && text.contains("green"), "{text}");
    press(&mut app, KeyCode::Char('a'));
    type_text(&mut app, "Archives");
    press(&mut app, KeyCode::Down);
    ctrl(&mut app, 'u');
    type_text(&mut app, "sea");
    let text = screen(&mut app);
    assert!(text.contains("red, orange, yellow, green, teal"), "{text}");
    press(&mut app, KeyCode::Enter);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTING_RULES);
    ctrl(&mut app, 'u');
    type_text(&mut app, "orange");
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    type_text(&mut app, "zip");
    let text = screen(&mut app);
    assert!(
        text.contains("backup.zip") && text.contains("orange"),
        "{text}"
    );
    press(&mut app, KeyCode::Enter);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTING_RULES);
    ctrl(&mut app, 's');
    assert!(screen(&mut app).contains("Rules saved"));
    let saved = rules(&app);
    assert_eq!(saved.rules[0].id, "reports");
    assert_eq!(saved.rules[1].name, "Archives");
    assert_eq!(saved.rules[1].color, FileColorSlot::Orange);
    assert_eq!(saved.rules[1].extensions, ["zip"]);

    press(&mut app, KeyCode::Enter);
    type_text(&mut app, " draft");
    assert!(!screen(&mut app).contains("Rules saved"));
    assert_eq!(rules(&app).rules, saved.rules);
    press(&mut app, KeyCode::Esc);

    app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    press(&mut app, KeyCode::Char(' '));
    ctrl(&mut app, 's');
    let moved = rules(&app);
    assert_eq!(moved.rules[0].id, saved.rules[1].id);
    assert!(!moved.rules[0].enabled);

    press(&mut app, KeyCode::Delete);
    ctrl(&mut app, 's');
    assert_eq!(rules(&app).rules, saved.rules[..1]);
}

#[test]
fn file_color_settings_preview_dims_an_ignored_file_like_the_pane() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("listing");
    std::fs::create_dir(&root).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&root)
        .env("LOCALAPPDATA", dir.path())
        .output()
        .unwrap();
    assert!(init.status.success(), "{:?}", init.stderr);
    std::fs::write(root.join(".gitignore"), "backup.zip\n").unwrap();
    std::fs::write(root.join("backup.zip"), b"zip").unwrap();
    std::fs::write(root.join("visible.zip"), b"zip").unwrap();
    let mut app = crate::test_support::open_isolated_app_with_settings(
        &root,
        "version = 1\n[vcs]\ngit = true\ngit_dim_ignored = true\n",
    );
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let ignored = git_changes::pane_git_marker(quickthorn_api::GitMarker::Ignored);
    let pane_color = loop {
        let buffer = screen_buffer(&mut app);
        // One pane only: both show this folder, and their marks arrive apart.
        let row = buffer.content().chunks(120).find_map(|cells| {
            let cells = &cells[..60];
            let text: String = cells.iter().map(|cell| cell.symbol()).collect();
            let start = text[..text.find("backup.zip")?].chars().count();
            text.split_whitespace()
                .any(|token| token == ignored)
                .then(|| cells[start].fg)
        });
        if let Some(color) = row {
            break color;
        }
        assert!(
            std::time::Instant::now() < settle_by,
            "Git markers did not settle"
        );
        std::thread::yield_now();
    };

    open_editor(&mut app);
    type_archive_rule(&mut app);
    let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
    let theme = TuiTheme::from_capabilities(ThemeChoice::System, false, false);
    terminal
        .draw(|frame| {
            app.file_colors_settings.as_ref().unwrap().draw(
                frame,
                frame.area(),
                &theme,
                app.dim_git_ignored(),
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let preview_color = |name| {
        buffer
            .content()
            .chunks(120)
            .find_map(|cells| {
                let text: String = cells[66..].iter().map(|cell| cell.symbol()).collect();
                let start = text.find(name)?;
                text.contains("orange").then(|| cells[66 + start].fg)
            })
            .expect("coloured draft match in preview")
    };
    assert_eq!(preview_color("backup.zip"), pane_color);
    assert_ne!(preview_color("visible.zip"), pane_color);
}

#[test]
#[ignore = "product loop: needs a built quickthorn-cli; run by forge e2e"]
fn file_color_settings_save_is_visible_in_quickthorn_cli() {
    let cli = std::env::var_os("QUICKTHORN_CLI_BIN")
        .expect("set QUICKTHORN_CLI_BIN to the built quickthorn-cli binary");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("listing");
    let local_app_data = dir.path().join("local-app-data");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&local_app_data).unwrap();
    let path = dir.path().join("file-colors.toml");
    std::fs::write(&path, STARTING_RULES).unwrap();
    let mut app = open_with_store(&root, &path);
    let initial = rules(&app).rules;
    open_editor(&mut app);
    type_archive_rule(&mut app);
    press(&mut app, KeyCode::Enter);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTING_RULES);
    ctrl(&mut app, 's');

    let output = std::process::Command::new(cli)
        .args(["colors", "list", "--file-colors-store"])
        .arg(&path)
        .arg("--json")
        .env("LOCALAPPDATA", local_app_data)
        .output()
        .expect("run quickthorn-cli colors list");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listed: FileColorRulesResult = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(&listed.rules[..initial.len()], initial.as_slice());
    assert_eq!(listed.rules.len(), initial.len() + 1);
    let added = &listed.rules[initial.len()];
    assert_eq!(added.id, "rule-1");
    assert_eq!(added.name, "Archives");
    assert_eq!(added.color, FileColorSlot::Orange);
}

#[test]
fn file_color_settings_names_the_catch_all_when_reordering_makes_it_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file-colors.toml");
    let starting = format!(
        "{STARTING_RULES}\n[[rule]]\nid = \"fallback\"\nname = \"Fallback\"\ncolor = \"muted\"\n"
    );
    std::fs::write(&path, &starting).unwrap();
    let mut app = open_with_store(dir.path(), &path);
    open_editor(&mut app);
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::ALT));

    let text = screen(&mut app);
    assert!(text.contains("Rule 1 (Fallback)"), "{text}");
    ctrl(&mut app, 's');
    assert_eq!(std::fs::read_to_string(path).unwrap(), starting);
}

#[test]
fn file_color_settings_explains_when_attributes_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_with_store(dir.path(), &dir.path().join("file-colors.toml"));
    open_editor(&mut app);
    press(&mut app, KeyCode::Char('a'));
    for _ in 0..6 {
        press(&mut app, KeyCode::Down);
    }
    let read_only = screen(&mut app);
    press(&mut app, KeyCode::Down);
    let system = screen(&mut app);
    press(&mut app, KeyCode::Down);
    let executable = screen(&mut app);
    for text in [&read_only, &system, &executable] {
        assert!(
            text.contains("Unknown matches neither Yes nor No."),
            "{text}"
        );
    }
    assert!(
        read_only.contains("Unix uses mode bits only."),
        "{read_only}"
    );
    assert!(system.contains("System is known on Windows."), "{system}");
    assert!(
        executable.contains("Executable is unknown on Windows."),
        "{executable}"
    );
}

#[test]
fn file_color_settings_keeps_broken_and_concurrently_changed_files_until_explicit_action() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file-colors.toml");
    let root = dir.path().join("listing");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("browse.txt"), b"content").unwrap();
    let broken = "invalid [toml\n";
    std::fs::write(&path, broken).unwrap();
    let mut app = crate::test_support::open_isolated_app_with_suggestions_at(
        &root,
        dir.path(),
        &dir.path().join("folder-suggestions.toml"),
    );
    let settle_by = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let text = loop {
        let text = screen(&mut app);
        if text.contains("browse.txt") {
            break text;
        }
        assert!(
            std::time::Instant::now() < settle_by,
            "listing fixture did not settle"
        );
        std::thread::yield_now();
    };
    assert!(text.contains("File colours could not load"), "{text}");
    assert!(text.contains("file-colors.toml"), "{text}");
    open_editor(&mut app);
    assert!(screen(&mut app).contains("Could not load"));
    ctrl(&mut app, 's');
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    press(&mut app, KeyCode::Char('r'));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    ctrl(&mut app, 's');
    assert!(screen(&mut app).contains("Rules saved"));
    assert!(rules(&app).rules.is_empty());

    press(&mut app, KeyCode::Char('a'));
    type_text(&mut app, "My draft");
    press(&mut app, KeyCode::Enter);
    std::fs::write(&path, STARTING_RULES).unwrap();
    ctrl(&mut app, 's');
    let text = screen(&mut app);
    assert!(
        text.contains("My draft") && text.contains("Save conflict"),
        "{text}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTING_RULES);
    ctrl(&mut app, 'r');
    assert!(screen(&mut app).contains("Discard draft and reload from disk?"));
    press(&mut app, KeyCode::Char('y'));
    let text = screen(&mut app);
    assert!(
        text.contains("Reports") && !text.contains("My draft"),
        "{text}"
    );
}
