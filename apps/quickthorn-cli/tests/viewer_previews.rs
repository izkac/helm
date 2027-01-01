//! Product checks for Markdown and delimited table preview modes.
#![allow(clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn view(path: &Path, args: &[&str]) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("view")
        .arg(path)
        .args(args)
        .output()
        .expect("run CLI viewer");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).expect("viewer output is UTF-8")
}

#[test]
fn viewer_preview_markdown_returns_safe_typed_content() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("release.md");
    fs::write(
        &path,
        "# Release\n\n<script>alert(1)</script>\n\n\
         [Opened manually](https://example.invalid/help) [Blocked](javascript:alert%281%29)\n\n\
         ![Diagram text](https://example.invalid/image.png)\n\n\
         ```rust\nlet release = 42;\n```\n\n\
         - Review\n- Publish\n\n| Phase | Units |\n| :--- | ---: |\n| Verify | 42 |\n",
    )
    .expect("Markdown fixture");
    let output = view(&path, &["--mode", "markdown"]);
    let preview: Value = serde_json::from_str(&output).expect("structured Markdown preview");
    assert_eq!(preview["blocks"][0]["kind"], "heading");
    assert_eq!(preview["blocks"][0]["level"], 1);
    assert_eq!(preview["blocks"][0]["children"][0]["text"], "Release");
    assert!(output.contains("https://example.invalid/help"));
    assert!(output.contains("Diagram text"));
    assert!(output.contains("let release = 42;"));
    let blocks = preview["blocks"].as_array().expect("Markdown blocks");
    assert!(blocks.iter().any(|block| block["kind"] == "list"));
    let table = blocks
        .iter()
        .find(|block| block["kind"] == "table")
        .expect("typed Markdown table");
    assert_eq!(table["alignments"], json!(["left", "right"]));
    assert_eq!(
        table["children"][1]["children"][1]["children"][0]["text"],
        "42"
    );
    for excluded in ["<script", "alert(1)", "javascript:", "/image.png"] {
        assert!(!output.contains(excluded), "{excluded} in {output}");
    }
}

#[test]
fn viewer_preview_oversized_markdown_falls_back_to_the_raw_window() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("large.md");
    let mut file = fs::File::create(&path).expect("create Markdown fixture");
    file.write_all(b"# Raw fallback\n").expect("write heading");
    file.set_len(4 * 1024 * 1024 + 1)
        .expect("exceed preview limit");
    drop(file);
    let output = view(&path, &["--mode", "markdown", "--len", "1"]);
    assert!(
        output.contains("preview_fallback: markdown-too-large"),
        "{output}"
    );
    assert!(output.contains("# Raw fallback"), "{output}");
}

#[test]
fn viewer_preview_table_sniffs_and_returns_the_requested_cells() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("inventory.csv");
    fs::write(
        &path,
        "id;note;units\r\n1;ordinary;2\r\n2;\"First; level\nSecond \"\"level\"\"\";5\r\n3;unused;9\n",
    )
    .expect("table fixture");
    let output = view(
        &path,
        &[
            "--mode",
            "table",
            "--offset",
            "1",
            "--len",
            "1",
            "--column-offset",
            "1",
            "--columns",
            "2",
        ],
    );
    let window: Value = serde_json::from_str(&output).expect("structured CSV window");
    assert_eq!(window["delimiter"], ";");
    assert_eq!(window["header"], json!(["note", "units"]));
    assert_eq!(
        window["rows"],
        json!([["First; level\nSecond \"level\"", "5"]])
    );
    assert_eq!(window["row_offset"], 1);
    assert_eq!(window["column_offset"], 1);
}

#[cfg(any(target_os = "linux", windows))]
const PDF_PAGES: &[u8] =
    include_bytes!("../../../crates/quickthorn-core/tests/fixtures/pdf/pages.pdf");
#[cfg(any(target_os = "linux", windows))]
const PDF_ENCRYPTED: &[u8] =
    include_bytes!("../../../crates/quickthorn-core/tests/fixtures/pdf/encrypted.pdf");

// macOS cannot cap the memory of the PDF reader, so it shows no PDF preview.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn viewer_pdf_renders_two_distinct_pages() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("pages.pdf");
    fs::write(&path, PDF_PAGES).expect("PDF fixture");
    // A page has five seconds to render; a busy machine can miss that.
    let page = |number: &str| -> Value {
        for _ in 0..5 {
            let output = view(&path, &["--mode", "pdf", "--page", number]);
            if output.trim() != "pdf_preview_fallback: timed-out" {
                return serde_json::from_str(&output)
                    .unwrap_or_else(|error| panic!("page {number}: {error}: {output}"));
            }
        }
        panic!("page {number} timed out five times");
    };
    let (first, second) = (page("1"), page("2"));
    assert_eq!(first["page"], 1);
    assert_eq!(second["page"], 2);
    for page in [&first, &second] {
        assert_eq!(page["page_count"], 2);
        assert_eq!(page["width"], 200);
        assert_eq!(page["height"], 160);
        assert!(page["png_base64"]
            .as_str()
            .expect("PNG payload")
            .starts_with("iVBORw0KGgo"));
    }
    assert_ne!(first["png_base64"], second["png_base64"]);
}

// macOS cannot cap the memory of the PDF reader, so it shows no PDF preview.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn viewer_pdf_reports_corruption_and_preserves_raw_modes() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("truncated.pdf");
    fs::write(&path, b"%PDF-1.7\nbroken").expect("corrupt PDF fixture");
    assert!(view(&path, &["--mode", "pdf"]).contains("pdf_preview_fallback: corrupt"));
    assert!(view(&path, &["--mode", "text"]).contains("%PDF-1.7"));
    assert!(view(&path, &["--mode", "hex"]).contains("25 50 44 46"));
}

// macOS cannot cap the memory of the PDF reader, so it shows no PDF preview.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn viewer_pdf_refuses_encryption_invalid_pages_and_unsupported_input() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let encrypted = dir.path().join("encrypted.pdf");
    fs::write(&encrypted, PDF_ENCRYPTED).expect("encrypted PDF fixture");
    assert!(view(&encrypted, &["--mode", "pdf"]).contains("pdf_preview_fallback: encrypted"));
    let unsupported = dir.path().join("unsupported.pdf");
    fs::write(&unsupported, b"not a PDF").expect("unsupported fixture");
    assert!(view(&unsupported, &["--mode", "pdf"]).contains("pdf_preview_fallback: unsupported"));
    let pages = dir.path().join("pages.pdf");
    fs::write(&pages, PDF_PAGES).expect("PDF fixture");
    assert!(view(&pages, &["--mode", "pdf", "--page", "3"])
        .contains("pdf_preview_fallback: page-out-of-range"));
}

// macOS cannot cap the memory of the PDF reader, so it shows no PDF preview.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn viewer_pdf_renders_an_archive_member_through_the_workspace() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let session = tempfile::tempdir().expect("session directory");
    fs::write(
        dir.path().join("pages.zip"),
        include_bytes!("../../../crates/quickthorn-core/tests/fixtures/pdf/pages.zip"),
    )
    .expect("ZIP containing the PDF fixture");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(dir.path())
        .arg("--session-store")
        .arg(session.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("workspace CLI");
    let script = concat!(
        "exec cursor.to {\"index\":1}\n",
        "exec nav.enter\nwait\n",
        "exec cursor.to {\"index\":1}\n",
        "exec view.open {\"mode\":\"hex\"}\n",
        "exec view.pdf_page {\"action\":\"goto\",\"page\":2}\nwait\n",
        "query-api {\"ViewerDocumentPreview\":{\"kind\":\"pdf\"}}\n",
    );
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("workspace script");
    let output = child.wait_with_output().expect("workspace result");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("UTF-8 output");
    let response: Value = serde_json::from_str(
        text.lines()
            .find_map(|line| line.strip_prefix("result: "))
            .expect("preview result"),
    )
    .expect("JSON preview");
    let preview = &response["ViewerDocumentPreview"]["preview"];
    assert_eq!(preview["state"], "ready", "{text}");
    assert_eq!(preview["snapshot"]["page"], 2);
    assert_eq!(preview["snapshot"]["page_count"], 2);
    assert!(preview["snapshot"]["png_base64"]
        .as_str()
        .expect("PNG")
        .starts_with("iVBORw0KGgo"));
}

#[test]
fn viewer_preview_key_value_and_formatted_text_work_and_fall_back() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let env_path = dir.path().join(".env");
    fs::write(
        &env_path,
        "# app config\nPORT=4000\nURL=https://example.invalid/#frag\nSECRET=raw-unmasked-value\n",
    )
    .expect("write .env");
    let env_example = dir.path().join(".env.example");
    fs::write(&env_example, "DEBUG=true\n").expect("write .env.example");
    let json_path = dir.path().join("pkg.json");
    fs::write(&json_path, r#"{"b":1,"a":[true,null]}"#).expect("write pkg.json");
    let xml_path = dir.path().join("data.xml");
    fs::write(
        &xml_path,
        "<root><item id=\"1\">Rock &amp; Roll</item></root>",
    )
    .expect("write data.xml");
    let bad_json = dir.path().join("bad.json");
    fs::write(&bad_json, "{broken").expect("write bad.json");
    let huge_env = dir.path().join("huge.env");
    let mut big = fs::File::create(&huge_env).expect("create huge.env");
    big.write_all(b"FIRST=1\n").expect("write header");
    big.set_len(1024 * 1024 + 64).expect("exceed 1 MiB cap");
    drop(big);

    let env_out: Value =
        serde_json::from_str(&view(&env_path, &["--mode", "key-value"])).expect("kv json");
    assert_eq!(env_out["format"], "dotenv");
    let items = env_out["sections"][0]["items"]
        .as_array()
        .expect("kv items");
    assert_eq!(items[0]["kind"], "comment");
    assert_eq!(items[1]["key"], "PORT");
    assert_eq!(items[1]["value_kind"], "number");
    assert_eq!(items[2]["value"], "https://example.invalid/#frag");
    assert_eq!(items[2]["value_kind"], "url");
    assert_eq!(items[3]["key"], "SECRET");
    assert_eq!(items[3]["value"], "raw-unmasked-value");

    let example_out: Value = serde_json::from_str(&view(&env_example, &["--mode", "key-value"]))
        .expect("env.example kv json");
    assert_eq!(example_out["sections"][0]["items"][0]["key"], "DEBUG");
    assert_eq!(
        example_out["sections"][0]["items"][0]["value_kind"],
        "boolean"
    );

    let json_out: Value = serde_json::from_str(&view(&json_path, &["--mode", "formatted-text"]))
        .expect("formatted json");
    assert_eq!(json_out["language"], "json");
    assert!(json_out["lines"].as_array().expect("lines").len() >= 5);
    assert!(!json_out["spans"].as_array().expect("spans").is_empty());

    let xml_out: Value = serde_json::from_str(&view(&xml_path, &["--mode", "formatted-text"]))
        .expect("formatted xml");
    assert_eq!(xml_out["language"], "xml");
    let xml_lines = xml_out["lines"].as_array().expect("xml lines");
    assert!(xml_lines
        .iter()
        .any(|line| line.as_str() == Some("  <item id=\"1\">Rock &amp; Roll</item>")));

    let bad_out = view(&bad_json, &["--mode", "formatted-text"]);
    assert!(
        bad_out.contains("preview_fallback: formatted-invalid-syntax"),
        "{bad_out}"
    );
    assert!(bad_out.contains("{broken"), "{bad_out}");

    let huge_out = view(&huge_env, &["--mode", "key-value", "--len", "2"]);
    assert!(
        huge_out.contains("preview_fallback: key-value-too-large"),
        "{huge_out}"
    );
    assert!(huge_out.contains("FIRST=1"), "{huge_out}");
}

#[test]
fn viewer_workspace_dev_syntax_and_quick_view_retarget() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let session = tempfile::tempdir().expect("session directory");
    fs::write(dir.path().join(".env"), "# dev\nPORT=4000\n").expect("write .env");
    fs::write(dir.path().join(".env.example"), "HOST=localhost\n").expect("write .env.example");
    fs::write(
        dir.path().join("Dockerfile"),
        "FROM rust:1.85\nRUN echo \"hi\"\n",
    )
    .expect("write Dockerfile");
    fs::write(
        dir.path().join("app.log"),
        "2026-12-15T10:00:00Z ERROR host=db\n",
    )
    .expect("write app.log");
    fs::write(dir.path().join("pkg.json"), r#"{"name":"quickthorn"}"#).expect("write pkg.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(dir.path())
        .arg("--session-store")
        .arg(session.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("workspace CLI");

    let script = concat!(
        // Unix hides `.env` and `.env.example` by default.
        "exec panel.toggle_hidden\n",
        "exec cursor.to {\"index\":1}\n",
        "exec view.open {\"mode\":\"auto\"}\n",
        "query-api {\"View\":{\"offset\":0,\"len\":20}}\n",
        "exec cursor.to {\"index\":2}\n",
        "exec view.open {\"mode\":\"auto\"}\n",
        "query-api {\"View\":{\"offset\":0,\"len\":20}}\n",
        "exec cursor.to {\"index\":3}\n",
        "exec view.open {\"mode\":\"auto\"}\n",
        "query-api {\"View\":{\"offset\":0,\"len\":20}}\n",
        "exec cursor.to {\"index\":4}\n",
        "exec view.open {\"mode\":\"auto\"}\n",
        "query-api {\"View\":{\"offset\":0,\"len\":20}}\n",
        "exec cursor.to {\"index\":5}\n",
        "exec view.open {\"mode\":\"auto\"}\n",
        "query-api {\"View\":{\"offset\":0,\"len\":20}}\n",
        "exec cursor.to {\"index\":1}\n",
        "exec view.quick_toggle\n",
        "query-api {\"QuickView\":{\"offset\":0,\"len\":20}}\n",
        "query-api {\"ViewerDocumentPreview\":{\"target\":\"quick-view\",\"kind\":\"key-value\"}}\n",
        "exec cursor.to {\"index\":5}\n",
        "query-api {\"QuickView\":{\"offset\":0,\"len\":20}}\n",
        "query-api {\"ViewerDocumentPreview\":{\"target\":\"quick-view\",\"kind\":\"formatted-text\"}}\n",
    );
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    let output = child.wait_with_output().expect("workspace output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    let results: Vec<Value> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .map(|raw| serde_json::from_str(raw).expect("valid result json"))
        .collect();
    assert_eq!(results.len(), 9, "expected 9 query-api results:\n{stdout}");

    let find_view = |suffix: &str| {
        results[..5]
            .iter()
            .find(|r| {
                r["View"]["path"]
                    .as_str()
                    .is_some_and(|p| p.ends_with(suffix))
            })
            .unwrap_or_else(|| panic!("missing View result for {suffix} in:\n{stdout}"))
    };

    let env_view = find_view("/.env");
    assert_eq!(env_view["View"]["rich_preview"], "key-value");
    let env_spans = env_view["View"]["payload"]["Text"]["spans"]
        .as_array()
        .expect(".env spans");
    assert!(env_spans.iter().any(|s| s["kind"] == "key"));
    assert!(env_spans.iter().any(|s| s["kind"] == "operator"));
    assert!(env_spans.iter().any(|s| s["kind"] == "comment"));

    let env_example_view = find_view("/.env.example");
    assert_eq!(env_example_view["View"]["rich_preview"], "key-value");

    let docker_view = find_view("/Dockerfile");
    assert!(docker_view["View"]["rich_preview"].is_null());
    let docker_spans = docker_view["View"]["payload"]["Text"]["spans"]
        .as_array()
        .expect("Dockerfile spans");
    assert!(docker_spans.iter().any(|s| s["kind"] == "keyword"));

    let log_view = find_view("/app.log");
    assert!(log_view["View"]["rich_preview"].is_null());
    let log_spans = log_view["View"]["payload"]["Text"]["spans"]
        .as_array()
        .expect("log spans");
    assert!(log_spans.iter().any(|s| s["kind"] == "comment"));
    assert!(log_spans.iter().any(|s| s["kind"] == "operator"));
    assert!(log_spans.iter().any(|s| s["kind"] == "key"));

    let json_view = find_view("/pkg.json");
    assert_eq!(json_view["View"]["rich_preview"], "formatted-text");

    // 5-6: Quick View on .env (index 1)
    assert_eq!(results[5]["View"]["rich_preview"], "key-value");
    assert_eq!(
        results[6]["ViewerDocumentPreview"]["preview"]["status"],
        "ready"
    );

    // 7-8: Quick View retargeted to pkg.json (index 5)
    assert_eq!(results[7]["View"]["rich_preview"], "formatted-text");
    assert_eq!(
        results[8]["ViewerDocumentPreview"]["preview"]["status"],
        "ready"
    );
}
