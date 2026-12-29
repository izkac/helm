//! User-facing docs must describe the shipped Enter / Ctrl+PgDn split.
#![allow(clippy::expect_used, clippy::panic)]

const USER_GUIDE: &str = include_str!("../../../docs/user-guide.md");
const RUNNING: &str = include_str!("../../../docs/running-quickthorn.md");

#[test]
fn user_guide_binds_enter_to_file_activate_not_nav_enter() {
    assert!(
        !USER_GUIDE.contains("not bound to Enter in this"),
        "user-guide still says file.activate is unbound from Enter"
    );
    assert!(
        !USER_GUIDE.contains("still run `nav.enter`"),
        "user-guide still says Enter runs nav.enter"
    );
}

#[test]
fn running_quickthorn_command_table_splits_enter_from_nav_enter() {
    assert!(
        !RUNNING.contains("Enter stays `nav.enter`"),
        "running-quickthorn still says Enter stays nav.enter"
    );
    let nav_row = RUNNING
        .lines()
        .find(|line| line.contains("| `nav.enter` |"))
        .expect("nav.enter table row");
    assert!(
        nav_row.contains("`Ctrl+PgDn`"),
        "nav.enter must keep Ctrl+PgDn, got {nav_row}"
    );
    assert!(
        !nav_row.contains("`Enter`"),
        "nav.enter table row must not advertise Enter, got {nav_row}"
    );
    let activate_row = RUNNING
        .lines()
        .find(|line| line.contains("| `file.activate` |"))
        .expect("file.activate table row");
    assert!(
        activate_row.contains("`Enter`"),
        "file.activate table row must advertise Enter, got {activate_row}"
    );
}
