use ratatui::{backend::TestBackend, Terminal};

#[test]
fn catalogue_pane_keeps_the_sibling_file_pane_visible() {
    let root = tempfile::tempdir().expect("fixture root");
    std::fs::write(root.path().join("sibling-marker.txt"), b"marker").expect("marker");
    let mut app = crate::test_support::open_isolated_app(root.path());
    app.shell
        .with_workspace_mut(|ws, _| ws.browse_network(quickthorn_core::PaneSide::Left))
        .expect("network");
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let frame = terminal.draw(|frame| app.draw(frame)).expect("draw");
        let text: String = frame
            .buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        if text.contains("sibling-marker.txt") || std::time::Instant::now() >= deadline {
            assert!(
                text.contains("Network catalogue"),
                "catalogue route renders: {text}"
            );
            assert!(
                text.contains("sibling-marker.txt"),
                "sibling remains visible: {text}"
            );
            break;
        }
        std::thread::yield_now();
    }
}
