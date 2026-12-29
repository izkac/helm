//! thumbnails-and-custom-columns product loop: drive a real workspace over
//! real files through `quickthorn-cli workspace` and assert the domain results —
//! lazy media cells, decoded thumbnails fetched by key, corrupt-file
//! fallback, and grid cursor steps.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use base64::Engine as _;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Driver {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    _stores: tempfile::TempDir,
}

/// One `query window` answer: row names and the JSON `window:` record.
struct Window {
    names: Vec<String>,
    meta: Value,
}

impl Window {
    fn index(&self, name: &str) -> usize {
        self.names
            .iter()
            .position(|row| row == name)
            .unwrap_or_else(|| panic!("{name} missing from {:?}", self.names))
    }
}

impl Driver {
    fn start(root: &Path) -> Self {
        let stores = tempfile::tempdir().expect("stores");
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["workspace", "--root"])
            .arg(root)
            .arg("--session-store")
            .arg(stores.path().join("session.toml"))
            .arg("--connections-store")
            .arg(stores.path().join("connections.toml"))
            .arg("--settings-store")
            .arg(stores.path().join("settings.toml"))
            .arg("--hotlist-store")
            .arg(stores.path().join("hotlist.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn quickthorn-cli workspace");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            _stores: stores,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write directive");
        self.stdin.flush().expect("flush");
    }

    /// Read lines until the next record starting with `prefix`; return the
    /// plain lines before it and the record's JSON.
    fn record(&mut self, prefix: &str) -> (Vec<String>, Value) {
        let mut before = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(read > 0, "quickthorn-cli exited before a `{prefix}` record");
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(json) = line.strip_prefix(&format!("{prefix}: ")) {
                return (before, serde_json::from_str(json).expect("record JSON"));
            }
            before.push(line.to_owned());
        }
    }

    fn window(&mut self) -> Window {
        self.send("query window left");
        let (lines, meta) = self.record("window");
        let count = meta["row_count"].as_u64().expect("row_count") as usize;
        let names = lines[lines.len() - count..]
            .iter()
            .map(|line| line.split('\t').next().unwrap_or_default().to_owned())
            .collect();
        Window { names, meta }
    }

    fn cursor(&mut self) -> String {
        self.send("query cursor left");
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).expect("read") > 0);
            if let Some(name) = line.trim_end().strip_prefix("cursor: ") {
                return name.to_owned();
            }
        }
    }

    fn finish(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().expect("wait").success());
    }
}

fn png(path: &Path, width: u32, height: u32) {
    image::RgbImage::from_pixel(width, height, image::Rgb([10, 120, 200]))
        .save_with_format(path, image::ImageFormat::Png)
        .expect("write fixture png");
}

#[test]
fn media_cells_and_thumbnails_load_lazily_through_the_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    png(&dir.path().join("photo.png"), 300, 150);
    std::fs::write(dir.path().join("broken.png"), b"\x89PNG\r\n\x1a\nbroken").expect("broken");
    std::fs::write(dir.path().join("notes.txt"), b"plain").expect("notes");
    let mut cli = Driver::start(dir.path());
    cli.send("wait");

    let plain = cli.window();
    assert!(
        plain.meta.get("columns").is_none(),
        "default set adds no cells"
    );
    assert!(plain.meta.get("thumbnails").is_none());

    cli.send(r#"exec view.column_set {"set":"media"}"#);
    cli.send("wait-enrichment left");
    let media = cli.window();
    let cells = &media.meta["columns"]["cells"];
    assert_eq!(media.meta["columns"]["set"], "media");
    assert_eq!(
        cells[media.index("photo.png")]["media"],
        json!({"ready": {"width": 300, "height": 150}})
    );
    assert!(cells[media.index("notes.txt")].get("media").is_none());

    cli.send("exec view.thumbnails_toggle");
    cli.send("wait-enrichment left");
    let grid = cli.window();
    let thumbs = &grid.meta["thumbnails"];
    assert_eq!(thumbs["size"], "medium");
    let photo = &thumbs["cells"][grid.index("photo.png")]["ready"];
    assert_eq!(
        (photo["width"].as_u64(), photo["height"].as_u64()),
        (Some(128), Some(64))
    );
    assert_eq!(thumbs["cells"][grid.index("broken.png")], "unavailable");
    assert_eq!(thumbs["cells"][grid.index("notes.txt")], Value::Null);

    let key = photo["key"].as_str().expect("thumbnail key").to_owned();
    cli.send(&format!("query-api {}", json!({"Thumbnail": {"key": key}})));
    let (_, answer) = cli.record("result");
    let encoded = answer["Thumbnail"]["png_base64"]
        .as_str()
        .expect("png bytes");
    let bytes = base64::prelude::BASE64_STANDARD
        .decode(encoded)
        .expect("base64");
    let decoded = image::load_from_memory(&bytes).expect("thumbnail decodes");
    assert_eq!((decoded.width(), decoded.height()), (128, 64));

    cli.finish();
}

#[test]
fn layouts_keep_the_cursor_and_use_the_existing_space_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..10 {
        std::fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").expect("file");
    }
    let mut cli = Driver::start(dir.path());
    cli.send("wait");
    cli.send(r#"exec cursor.to {"index":1}"#);
    for mode in ["compact", "tiles"] {
        cli.send(&format!("exec view.{mode}"));
        assert_eq!(cli.cursor(), "f00.txt");
        cli.send(r#"exec view.grid_columns {"columns":3}"#);
        cli.send("exec cursor.down");
        assert_eq!(cli.cursor(), "f03.txt");
        cli.send("exec cursor.up");
        let window = cli.window();
        assert_eq!(window.meta["view_mode"], mode);
        assert!(window.meta.get("thumbnails").is_none());
    }
    cli.send("exec view.space_usage");
    cli.send("wait-usage");
    let window = cli.window();
    assert_eq!(window.meta["view_mode"], "space_usage");
    assert!(
        window.meta["usage"]["rows"]
            .as_array()
            .expect("usage rows")
            .len()
            >= 10
    );
    assert_eq!(cli.cursor(), "f00.txt");
    cli.send("exec view.details");
    assert!(cli.window().meta.get("view_mode").is_none());
    cli.finish();
}

#[test]
fn grouped_sections_fold_and_restore_the_underlying_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, bytes) in [("a.txt", 1), ("b.PDF", 2), ("c.pdf", 3)] {
        std::fs::write(dir.path().join(name), vec![0; bytes]).expect("file");
    }
    let mut cli = Driver::start(dir.path());
    cli.send("wait");
    cli.send("exec view.grouped");
    let win = cli.window();
    assert_eq!(win.meta["view_mode"], "grouped");
    assert_eq!(win.meta["sections"]["groups"][0]["label"], "PDF documents");
    cli.send(r#"exec view.grouped {"by":"extension"}"#);
    let win = cli.window();
    let pdf = &win.meta["sections"]["groups"][0];
    assert_eq!(pdf["label"], ".pdf");
    assert_eq!(pdf["count"], 2);
    assert_eq!(pdf["bytes"], 5);
    cli.send(r#"exec view.fold {"group":".pdf","collapsed":true}"#);
    assert_eq!(cli.window().names, ["..", "a.txt"]);
    cli.send(r#"exec view.fold {"collapsed":true}"#);
    assert_eq!(cli.window().names, [".."]);
    cli.send(r#"exec view.fold {"collapsed":false}"#);
    assert_eq!(cli.window().names.len(), 4);
    cli.send(r#"exec view.grouped {"by":"size"}"#);
    assert_eq!(cli.window().meta["sections"]["groups"][0]["count"], 3);
    cli.send("exec view.details");
    assert_eq!(cli.window().names, ["..", "a.txt", "b.PDF", "c.pdf"]);
    cli.finish();
}

#[test]
fn timeline_groups_visible_entries_and_restores_name_order() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("folder")).expect("folder");
    let now = SystemTime::now();
    for (name, days) in [("a.txt", 100), ("z.txt", 0)] {
        std::fs::File::create(dir.path().join(name))
            .expect("file")
            .set_modified(now - Duration::from_secs(days * 86400))
            .expect("mtime");
    }
    let mut cli = Driver::start(dir.path());
    cli.send("wait");
    cli.send(r#"exec cursor.to {"index":2}"#);
    assert_eq!(cli.cursor(), "a.txt");
    cli.send("exec view.timeline");
    let win = cli.window();
    assert_eq!(win.meta["view_mode"], "timeline");
    assert_eq!(win.names, ["..", "folder", "z.txt", "a.txt"]);
    assert_eq!(
        win.meta["timeline"],
        json!(["parent", "folders", "today", "older"])
    );
    assert_eq!(cli.cursor(), "a.txt");
    cli.send("exec view.details");
    let win = cli.window();
    assert_eq!(win.names, ["..", "folder", "a.txt", "z.txt"]);
    assert!(win.meta.get("timeline").is_none());
    assert_eq!(cli.cursor(), "a.txt");
    cli.finish();
}

#[test]
fn compact_arrows_wrap_columns_including_held_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..10 {
        std::fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").expect("file");
    }
    let mut cli = Driver::start(dir.path());
    cli.send("wait");
    cli.send("exec view.compact");
    cli.send(r#"exec view.grid_columns {"columns":3}"#);
    cli.send(r#"exec cursor.to {"index":9}"#);
    cli.send("exec cursor.down");
    assert_eq!(cli.cursor(), "f00.txt");
    cli.send("exec cursor.up");
    assert_eq!(cli.cursor(), "f08.txt");
    cli.send(r#"exec cursor.down {"rows":5}"#);
    assert_eq!(cli.cursor(), "f01.txt");
    cli.send(r#"exec cursor.up {"rows":5}"#);
    assert_eq!(cli.cursor(), "f08.txt");
    cli.send("exec cursor.page_down {\"rows\":3}");
    assert_eq!(cli.cursor(), "f09.txt", "paging stays in listing order");
    cli.finish();
}

#[test]
fn grid_cursor_steps_by_reported_columns_through_the_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..10 {
        std::fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").expect("file");
    }
    let mut cli = Driver::start(dir.path());
    cli.send("wait");
    cli.send(r#"exec cursor.to {"index":1}"#);
    cli.send("exec cursor.right");
    assert_eq!(cli.cursor(), "f00.txt", "Details ignores Right");
    cli.send("exec view.thumbnails_toggle");
    cli.send(r#"exec view.grid_columns {"columns":3}"#);
    cli.send("exec cursor.down");
    assert_eq!(cli.cursor(), "f03.txt", "Down moves one grid row");
    cli.send("exec cursor.right");
    assert_eq!(cli.cursor(), "f04.txt");
    cli.finish();
}
