//! The terminal input path consumes the supplied core metadata.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn picker_runtime_honors_supplied_navigation_binding() {
    let directory = tempfile::tempdir().expect("root");
    let mut app = crate::test_support::open_isolated_app(directory.path());
    app.execute_command("hotlist.add", serde_json::Value::Null)
        .expect("save current folder");
    app.favorites_height.set(12);
    app.open_favorites_picker().expect("picker");
    let args = app.favorites.as_ref().expect("picker").search_args();
    let mut window = app.query_folder_search(args).expect("core window");
    assert!(!window.rows.is_empty(), "the open folder is a result");
    window.bindings.new_tab = "Ctrl+T".into();
    app.favorites.as_mut().expect("picker").apply_search(window);
    let before = app.workspace_snapshot().expect("workspace").left.tabs.len();
    assert_eq!(
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL)),
        super::FeedOutcome::Pending
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.folder_open.is_some() {
        app.handle_events([]);
        assert!(
            std::time::Instant::now() < deadline,
            "the supplied binding did not finish"
        );
        std::thread::yield_now();
    }
    assert_eq!(app.mode, super::UiMode::Normal);
    assert_eq!(
        app.workspace_snapshot().expect("workspace").left.tabs.len(),
        before + 1,
        "the supplied chord must actually open the selected folder in a new tab"
    );
}
