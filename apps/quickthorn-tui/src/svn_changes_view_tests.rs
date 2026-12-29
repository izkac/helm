use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{Command, Query, QueryResult, SvnChangesPage, SvnServerCheckState};
use ratatui::{backend::TestBackend, Terminal};
use std::{
    fs,
    path::Path,
    process,
    time::{Duration, Instant},
};

use super::{handle_query, App};

fn svn(root: &Path, args: &[&str]) {
    let output = process::Command::new("svn")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "svn {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn draw(app: &mut App, terminal: &mut Terminal<TestBackend>) -> String {
    terminal.draw(|frame| app.draw(frame)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn wait_for(app: &App, path: &str, server_checked: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = app
            .shell
            .with_workspace(|ws, registry, keymap| {
                handle_query(
                    Some(ws),
                    registry,
                    keymap,
                    Query::SvnChanges {
                        offset: 0,
                        limit: 25,
                    },
                )
            })
            .unwrap();
        if let QueryResult::SvnChanges(SvnChangesPage::Ready {
            rows,
            refreshing: false,
            server_check,
            ..
        }) = &result
        {
            if rows
                .iter()
                .any(|row| Path::new(&row.path) == Path::new(path))
                && matches!(server_check, SvnServerCheckState::Done { .. }) == server_checked
            {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "SVN never produced {path}: {result:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn svn_changes_workspace_keys_render_refresh_check_and_jump_from_a_painted_row() {
    let disk = tempfile::tempdir().unwrap();
    let repo = disk.path().join("repo");
    let output = match process::Command::new("svnadmin")
        .arg("create")
        .arg(&repo)
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("svnadmin: {error}"),
    };
    assert!(output.status.success());
    if matches!(process::Command::new("svn").arg("--version").output(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return;
    }
    let url = format!(
        "file://{}{}/repo",
        if cfg!(windows) { "/" } else { "" },
        disk.path()
            .display()
            .to_string()
            .replace('\\', "/")
            .replace(' ', "%20")
    );
    svn(disk.path(), &["checkout", &url, "wc"]);
    let wc = disk.path().join("wc");
    fs::create_dir(wc.join("nested")).unwrap();
    fs::write(wc.join("nested/content"), "base").unwrap();
    fs::write(wc.join("nested/property"), "base").unwrap();
    svn(&wc, &["add", "nested"]);
    svn(&wc, &["commit", "-m", "fixture"]);
    fs::write(wc.join("nested/content"), "changed").unwrap();
    svn(
        &wc,
        &["propset", "quickthorn:test", "value", "nested/property"],
    );
    let mut app = crate::test_support::open_isolated_app_with_settings(
        &wc,
        "version = 1\n[vcs]\nsvn = true\n",
    );
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT));
    assert!(draw(&mut app, &mut terminal).contains("SVN Changes"));
    wait_for(&app, "nested/content", false);
    let before = app.workspace_snapshot().unwrap();
    let painted = draw(&mut app, &mut terminal).replace(r"\\", "/");
    assert!(painted.contains(&url));
    assert!(painted.contains("Revisions"));
    assert!(painted.contains("M   nested/content"), "{painted}");
    assert!(painted.contains("  M nested/property"), "{painted}");
    assert!(painted.contains("Server: not checked"), "{painted}");
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(draw(&mut app, &mut terminal).contains("Server: not checked"));
    app.handle_key(KeyCode::Char('c').into());
    wait_for(&app, "nested/content", true);
    assert!(draw(&mut app, &mut terminal).contains("Server checked"));
    app.handle_key(KeyCode::Char('r').into());
    wait_for(&app, "nested/content", false);
    app.handle_key(KeyCode::Enter.into());
    assert_eq!(app.workspace_snapshot().unwrap().left, before.left);

    draw(&mut app, &mut terminal);
    svn(&wc, &["revert", "nested/content", "nested/property"]);
    fs::write(wc.join("nested/new"), "unversioned").unwrap();
    app.shell
        .dispatch_command(Command::RefreshSvnChanges)
        .unwrap();
    wait_for(&app, "nested/new", false);
    app.handle_key(KeyCode::Enter.into());
    assert_eq!(app.workspace_snapshot().unwrap().left, before.left);
    let painted = draw(&mut app, &mut terminal).replace(r"\\", "/");
    assert!(painted.contains("?   nested/new"), "{painted}");
    app.handle_key(KeyCode::Enter.into());
    let after = app.workspace_snapshot().unwrap();
    assert_ne!(after.left, before.left);
    assert_eq!(after.right, before.right);

    fs::remove_file(wc.join("nested/new")).unwrap();
    svn(&wc, &["update"]);
    svn(disk.path(), &["checkout", &url, "upstream"]);
    let upstream = disk.path().join("upstream");
    fs::write(upstream.join("nested/content"), "upstream edit").unwrap();
    svn(&upstream, &["commit", "-m", "upstream only"]);
    svn(
        &upstream,
        &[
            "lock",
            "nested/property",
            "-m",
            "upstream lock",
            "--username",
            "other-owner",
        ],
    );
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT));
    wait_for(&app, "nested/new", false);
    app.handle_key(KeyCode::Char('r').into());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if draw(&mut app, &mut terminal).contains("Working copy is clean.") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "SVN working copy never appeared clean"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    app.handle_key(KeyCode::Char('c').into());
    wait_for(&app, "nested/content", true);
    let painted = draw(&mut app, &mut terminal).replace(r"\\", "/");
    assert!(!painted.contains("Working copy is clean."), "{painted}");
    assert!(painted.contains(">     nested/content · *"), "{painted}");
    assert!(
        painted.contains("      nested/property · Lock owner: other-owner"),
        "{painted}"
    );
}
