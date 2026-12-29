//! Catalog title for shared activation must cover open / enter / launch.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::phase2a_commands;

#[test]
fn file_activate_title_covers_open_enter_and_launch_not_directory_only() {
    let meta = phase2a_commands()
        .into_iter()
        .find(|m| m.id.as_str() == "file.activate")
        .expect("file.activate must be catalogued");
    let title = meta.title;
    let lower = title.to_ascii_lowercase();
    assert!(
        lower.contains("open"),
        "title must mention open, got {title:?}"
    );
    assert!(
        lower.contains("enter"),
        "title must mention enter, got {title:?}"
    );
    assert!(
        lower.contains("launch"),
        "title must mention launch, got {title:?}"
    );
    assert_ne!(
        title, "Enter Directory or Archive",
        "ordinary-file menus must not reuse the directory-only nav.enter title"
    );
}
