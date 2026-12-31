//! `updates check` against a local stand-in for GitHub, and the setting.
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output};

use serde_json::{json, Value};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn cli(feed: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(args)
        .env("QUICKTHORN_UPDATE_FEED", feed)
        .output()
        .unwrap()
}

/// Names `tag` as the latest release, once.
fn github(tag: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let feed = format!("http://{}", listener.local_addr().unwrap());
    let body = json!({ "tag_name": tag }).to_string();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let length = body.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        )
        .unwrap();
    });
    feed
}

#[test]
fn a_newer_release_is_reported_with_its_page() {
    let output = cli(&github("v999.0.1"), &["updates", "check", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        status,
        json!({
            "current": VERSION,
            "latest": "999.0.1",
            "available": true,
            "url": "https://github.com/izkac/quickthorn/releases/tag/v999.0.1"
        })
    );
    let text = cli(&github("v999.0.1"), &["updates", "check"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains(&format!("999.0.1 is available. You have {VERSION}.")));
}

#[test]
fn the_same_or_an_older_release_is_no_news() {
    for tag in [format!("v{VERSION}"), "v0.0.1".to_owned()] {
        let output = cli(&github(&tag), &["updates", "check"]);
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("is up to date"), "{text}");
    }
}

#[test]
fn an_unreachable_github_fails_with_advice() {
    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let feed = format!("http://{}", unused.local_addr().unwrap());
    drop(unused);
    let output = cli(&feed, &["updates", "check", "--json"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(text.contains("Check the internet connection"), "{text}");
}

#[test]
fn the_setting_is_on_until_it_is_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    let settings = |args: &[&str]| -> Value {
        let mut all = vec!["settings", "--store", store.to_str().unwrap()];
        all.extend(args);
        let output = cli("", &all);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let field = "updates.check";
    assert_eq!(
        settings(&["set", field, "false", "--dry-run", "--json"]),
        json!({"field": field, "before": true, "value": false, "dry_run": true})
    );
    assert!(!store.exists());
    settings(&["set", field, "false", "--json"]);
    assert_eq!(
        settings(&["show", "--json"])["updates"],
        json!({"check": false})
    );
}
