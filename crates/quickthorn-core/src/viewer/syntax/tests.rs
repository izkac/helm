use super::detect::{
    detect_filename, detect_language, detect_shebang, lookup_extension, LanguageId,
};
use super::{spans_for_window, SyntaxKind, SyntaxSpan};
use crate::viewer::text::TextLine;

fn lines(text: &str) -> Vec<TextLine> {
    text.split('\n')
        .enumerate()
        .map(|(i, l)| TextLine {
            line_index: i as u64,
            byte_offset: 0,
            text: l.to_owned(),
        })
        .collect()
}

fn spans_for_ext(ext: &str, text: &str) -> Vec<SyntaxSpan> {
    spans_for_window(lookup_extension(ext), &lines(text))
}

fn has_kind(spans: &[SyntaxSpan], kind: SyntaxKind, text: &str, needle: &str) -> bool {
    spans
        .iter()
        .any(|s| s.kind == kind && text.get(s.start..s.end) == Some(needle))
}

#[test]
fn unknown_extension_stays_plain() {
    let text = "whatever content 123 \"str\"";
    let spans = spans_for_ext("xyz-nope", text);
    assert!(
        spans.is_empty(),
        "unknown extension must not produce spans, got {spans:?}"
    );
}

#[test]
fn detect_handles_exact_compound_extension_and_shebang() {
    assert_eq!(detect_filename(".env"), Some(LanguageId::Dotenv));
    assert_eq!(detect_filename(".env.example"), Some(LanguageId::Dotenv));
    assert_eq!(detect_filename("env.example"), Some(LanguageId::Dotenv));
    assert_eq!(
        detect_filename("env.production.example"),
        Some(LanguageId::Dotenv)
    );
    assert_eq!(detect_filename("sample.env"), Some(LanguageId::Dotenv));
    assert_eq!(
        detect_filename("deploy.env.example"),
        Some(LanguageId::Dotenv)
    );
    assert_eq!(
        detect_filename("deploy.env.prod.example"),
        Some(LanguageId::Dotenv)
    );
    assert_eq!(detect_filename("app.env.local"), Some(LanguageId::Dotenv));
    assert_eq!(detect_filename("app.env.dist"), Some(LanguageId::Dotenv));
    assert_eq!(detect_filename("app.env.ts"), Some(LanguageId::TypeScript));
    assert_eq!(detect_filename("config.env.json"), Some(LanguageId::Json));
    assert_eq!(detect_filename("deploy.sh.example"), None);
    assert_eq!(detect_filename("readme.example"), None);
    assert_eq!(detect_filename("Dockerfile"), Some(LanguageId::Dockerfile));
    assert_eq!(
        detect_filename("Dockerfile.prod"),
        Some(LanguageId::Dockerfile)
    );
    assert_eq!(detect_filename("Makefile"), Some(LanguageId::Makefile));
    assert_eq!(detect_filename("Justfile"), Some(LanguageId::Makefile));
    assert_eq!(detect_filename("CMakeLists.txt"), Some(LanguageId::Cmake));
    assert_eq!(detect_filename("Cargo.lock"), Some(LanguageId::Toml));
    assert_eq!(detect_filename(".gitignore"), Some(LanguageId::Ignore));
    assert_eq!(detect_filename(".editorconfig"), Some(LanguageId::Ini));
    assert_eq!(detect_filename("tsconfig.json"), Some(LanguageId::Jsonc));
    assert_eq!(
        detect_filename("tsconfig.build.json"),
        Some(LanguageId::Jsonc)
    );
    assert_eq!(
        detect_shebang("#!/usr/bin/env python3"),
        Some(LanguageId::Python)
    );
    assert_eq!(detect_shebang("#!/bin/bash"), Some(LanguageId::Shell));
    assert_eq!(
        detect_language("run-tool", Some("#!/usr/bin/env node")),
        Some(LanguageId::JavaScript)
    );
    assert_eq!(detect_language("README.xyz", Some("plain text")), None);
}

#[test]
fn c_family_covers_keyword_comment_string() {
    for ext in ["c", "h"] {
        let text = "// leading comment\nint x = 1;\nchar *s = \"hi\";\n";
        let spans = spans_for_ext(ext, text);
        assert!(has_kind(&spans, SyntaxKind::Keyword, text, "int"));
        assert!(has_kind(
            &spans,
            SyntaxKind::Comment,
            text,
            "// leading comment"
        ));
        assert!(has_kind(&spans, SyntaxKind::String, text, "\"hi\""));
    }
}

#[test]
fn cpp_family_covers_keyword_comment_string() {
    for ext in ["cpp", "hpp", "cc", "cxx"] {
        let text = "// note\nclass Foo { public: int x; };\nauto s = \"hi\";\n";
        let spans = spans_for_ext(ext, text);
        assert!(has_kind(&spans, SyntaxKind::Keyword, text, "class"));
        assert!(has_kind(&spans, SyntaxKind::Comment, text, "// note"));
        assert!(has_kind(&spans, SyntaxKind::String, text, "\"hi\""));
    }
}

#[test]
fn go_java_ruby_shell_yaml_sql_highlight() {
    let go = "// pkg doc\nfunc main() {\n\ts := \"hi\"\n}\n";
    let go_spans = spans_for_ext("go", go);
    assert!(has_kind(&go_spans, SyntaxKind::Keyword, go, "func"));
    assert!(has_kind(&go_spans, SyntaxKind::Comment, go, "// pkg doc"));
    assert!(has_kind(&go_spans, SyntaxKind::String, go, "\"hi\""));

    let java = "// header\npublic class Foo {\n\tString s = \"hi\";\n}\n";
    let java_spans = spans_for_ext("java", java);
    assert!(has_kind(&java_spans, SyntaxKind::Keyword, java, "public"));
    assert!(has_kind(
        &java_spans,
        SyntaxKind::Comment,
        java,
        "// header"
    ));
    assert!(has_kind(&java_spans, SyntaxKind::String, java, "\"hi\""));

    let rb = "# note\ndef greet\n  s = 'hi'\nend\n";
    let rb_spans = spans_for_ext("rb", rb);
    assert!(has_kind(&rb_spans, SyntaxKind::Keyword, rb, "def"));
    assert!(has_kind(&rb_spans, SyntaxKind::Comment, rb, "# note"));
    assert!(has_kind(&rb_spans, SyntaxKind::String, rb, "'hi'"));

    let sh = "# note\nif [ -f x ]; then\n  echo \"hi\"\nfi\n";
    let sh_spans = spans_for_ext("sh", sh);
    assert!(has_kind(&sh_spans, SyntaxKind::Keyword, sh, "if"));
    assert!(has_kind(&sh_spans, SyntaxKind::Comment, sh, "# note"));
    assert!(has_kind(&sh_spans, SyntaxKind::String, sh, "\"hi\""));

    let yaml = "# note\nkey: \"hi\"\nflag: true\n";
    let yaml_spans = spans_for_ext("yaml", yaml);
    assert!(has_kind(&yaml_spans, SyntaxKind::Key, yaml, "key"));
    assert!(has_kind(&yaml_spans, SyntaxKind::Keyword, yaml, "true"));
    assert!(has_kind(&yaml_spans, SyntaxKind::Comment, yaml, "# note"));
    assert!(has_kind(&yaml_spans, SyntaxKind::String, yaml, "\"hi\""));

    let sql = "-- note\nSELECT * FROM t WHERE name = 'hi';\n";
    let sql_spans = spans_for_ext("sql", sql);
    assert!(has_kind(&sql_spans, SyntaxKind::Keyword, sql, "SELECT"));
    assert!(has_kind(&sql_spans, SyntaxKind::Comment, sql, "-- note"));
    assert!(has_kind(&sql_spans, SyntaxKind::String, sql, "'hi'"));
}

#[test]
fn markup_and_css_emit_type_key_operator_and_comment() {
    let html = "<!-- note -->\n<div class=\"hi\">text</div>\n";
    let html_spans = spans_for_ext("html", html);
    assert!(has_kind(&html_spans, SyntaxKind::Type, html, "div"));
    assert!(has_kind(&html_spans, SyntaxKind::Key, html, "class"));
    assert!(has_kind(&html_spans, SyntaxKind::Operator, html, "="));
    assert!(has_kind(
        &html_spans,
        SyntaxKind::Comment,
        html,
        "<!-- note -->"
    ));
    assert!(has_kind(&html_spans, SyntaxKind::String, html, "\"hi\""));

    let css = "/* note */\n.box { color: #ff00aa; background: url(\"hi\"); }\n";
    let css_spans = spans_for_ext("css", css);
    assert!(has_kind(&css_spans, SyntaxKind::Key, css, "color"));
    assert!(has_kind(&css_spans, SyntaxKind::Comment, css, "/* note */"));
    assert!(has_kind(&css_spans, SyntaxKind::String, css, "\"hi\""));
    assert!(
        !has_kind(
            &css_spans,
            SyntaxKind::Comment,
            css,
            "#ff00aa; background: url(\"hi\"); }"
        ),
        "CSS hex color must not start a comment: {css_spans:?}"
    );
}

#[test]
fn numeric_literals_respect_identifier_and_string_boundaries() {
    for (ext, text) in [
        ("rs", "let x = 42;\nlet y = 3.14;\n"),
        ("c", "int x = 42;\ndouble y = 3.14;\n"),
        ("go", "x := 42\n"),
        ("sql", "SELECT 42 FROM t;\n"),
    ] {
        let spans = spans_for_ext(ext, text);
        assert!(has_kind(&spans, SyntaxKind::Number, text, "42"), "{ext}");
    }
    let id_text = "let line5 = 1;\n";
    let id_spans = spans_for_ext("rs", id_text);
    assert!(!has_kind(&id_spans, SyntaxKind::Number, id_text, "5"));
    assert!(has_kind(&id_spans, SyntaxKind::Number, id_text, "1"));

    let masked = "// 2024\nlet s = \"2024\";\n";
    let masked_spans = spans_for_ext("rs", masked);
    assert!(!masked_spans.iter().any(|s| s.kind == SyntaxKind::Number));
}

#[test]
fn dotenv_log_diff_and_expanded_kinds_highlight_accurately() {
    let env_text = "# dev\nPORT=4000\nFLAG=true\nURL=https://example.com/#frag\n";
    let env_spans = spans_for_ext("env", env_text);
    assert!(has_kind(&env_spans, SyntaxKind::Comment, env_text, "# dev"));
    assert!(has_kind(&env_spans, SyntaxKind::Key, env_text, "PORT"));
    assert!(has_kind(&env_spans, SyntaxKind::Operator, env_text, "="));
    assert!(has_kind(&env_spans, SyntaxKind::Number, env_text, "4000"));
    assert!(has_kind(&env_spans, SyntaxKind::Keyword, env_text, "true"));
    assert!(
        !has_kind(&env_spans, SyntaxKind::Comment, env_text, "#frag"),
        "URL fragment must not be mis-tagged as comment: {env_spans:?}"
    );

    let log_text = "2026-12-15T10:00:00Z ERROR failed host=db\n";
    let log_spans = spans_for_ext("log", log_text);
    assert!(has_kind(
        &log_spans,
        SyntaxKind::Operator,
        log_text,
        "ERROR"
    ));
    assert!(has_kind(&log_spans, SyntaxKind::Key, log_text, "host"));
    assert!(has_kind(
        &log_spans,
        SyntaxKind::Comment,
        log_text,
        "2026-12-15T10:00:00Z"
    ));

    let diff_text = "--- a/foo\n+++ b/foo\n@@ -1,2 +1,2 @@\n-old\n+new\n";
    let diff_spans = spans_for_ext("diff", diff_text);
    assert!(has_kind(
        &diff_spans,
        SyntaxKind::Type,
        diff_text,
        "@@ -1,2 +1,2 @@"
    ));
    assert!(has_kind(&diff_spans, SyntaxKind::Operator, diff_text, "-"));
    assert!(has_kind(&diff_spans, SyntaxKind::Operator, diff_text, "+"));
}

#[test]
fn multibyte_utf8_never_panics_and_produces_valid_char_boundaries() {
    for (ext, text) in [
        ("rs", "// čšž — emoji 🚀\nlet x = \"ž\";\n"),
        ("html", "<!-- čšž -->\n<div title=\"🚀\">č</div>\n"),
        ("env", "# čšž\nNAME=Živa\n"),
        ("json", "{\"ključ\": \"vrednost 🚀\"}\n"),
        ("log", "2026-12-15T10:00:00Z WARN čšž msg=\"🚀\"\n"),
    ] {
        let spans = spans_for_ext(ext, text);
        for span in &spans {
            assert!(
                text.is_char_boundary(span.start) && text.is_char_boundary(span.end),
                "{ext}: invalid char boundary in {span:?}"
            );
        }
    }
}

/// Regression (ec7b9ce7): Quick View hung on "Loading…" for a `.ts` file whose
/// doc comment held `§` — byte-level scanning must survive multi-byte UTF-8.
#[test]
fn line_comment_scan_survives_multibyte_text() {
    let text = "/**\n * § add — x\n */\nconst a = 1; // naïve ✓\n";
    for ext in ["ts", "py", "sql"] {
        let _ = spans_for_ext(ext, text);
    }
    let spans = spans_for_ext("ts", text);
    assert!(has_kind(&spans, SyntaxKind::Comment, text, "// naïve ✓"));
}

#[test]
fn group2_review_regressions_hold() {
    // Important 1: C++ digit separators and Go/C single quotes do not swallow lines into strings
    let cpp = "int n = 1'000; return n;\n";
    let cpp_spans = spans_for_ext("cpp", cpp);
    assert!(
        !cpp_spans.iter().any(|s| s.kind == SyntaxKind::String),
        "C++ digit separator must not start a string: {cpp_spans:?}"
    );
    assert!(has_kind(&cpp_spans, SyntaxKind::Keyword, cpp, "return"));

    // Important 2: CSS url(https://...) and url(\n//...) do not treat // as a comment, while SCSS //, xurl(//...), and JS new URL( // base) do
    let css = ".box { background: url(https://cdn.example/a.png); mask: url(\n//cdn.example/b.png); color: #ff00aa; }\nxurl(// comment)\n// scss note\n";
    let css_spans = spans_for_ext("scss", css);
    assert!(has_kind(&css_spans, SyntaxKind::Key, css, "color"));
    assert!(has_kind(
        &css_spans,
        SyntaxKind::Comment,
        css,
        "// scss note"
    ));
    assert!(has_kind(
        &css_spans,
        SyntaxKind::Comment,
        css,
        "// comment)"
    ));
    assert!(
        !css_spans
            .iter()
            .any(|s| s.kind == SyntaxKind::Comment && css[s.start..s.end].contains("cdn.example")),
        "URL scheme/protocol-relative // must not start a comment: {css_spans:?}"
    );
    let js_url = "const u = new URL( // base comment\n  'https://example.invalid');\n";
    let js_spans = spans_for_ext("js", js_url);
    assert!(has_kind(
        &js_spans,
        SyntaxKind::Comment,
        js_url,
        "// base comment"
    ));

    // Minor 1: INI supports : delimiter while preserving #fff values
    let ini = "color: #fff\n";
    let ini_spans = spans_for_ext("ini", ini);
    assert!(has_kind(&ini_spans, SyntaxKind::Key, ini, "color"));
    assert!(has_kind(&ini_spans, SyntaxKind::Operator, ini, ":"));
    assert!(!ini_spans.iter().any(|s| s.kind == SyntaxKind::Comment));

    // Minor 2: .env value that is only a comment still highlights the comment
    let env_empty_comment = "OPTIONAL= # empty\nCOLOR=#fff\n";
    let env_spans = spans_for_ext("env", env_empty_comment);
    assert!(has_kind(
        &env_spans,
        SyntaxKind::Comment,
        env_empty_comment,
        "# empty"
    ));
    assert!(!has_kind(
        &env_spans,
        SyntaxKind::Comment,
        env_empty_comment,
        "#fff"
    ));

    // Minor 3 & 4: perl shebang and csv/tsv extensions resolve
    assert_eq!(
        detect_shebang("#!/usr/bin/env perl"),
        Some(LanguageId::Perl)
    );
    assert_eq!(detect_filename("data.csv"), Some(LanguageId::Csv));
    assert_eq!(detect_filename("data.tsv"), Some(LanguageId::Csv));

    // Minor 5: ISO timestamp stops after Z instead of consuming trailing hyphen
    let log = "2026-12-15T10:00:00Z-hello ERROR\n";
    let log_spans = spans_for_ext("log", log);
    assert!(has_kind(
        &log_spans,
        SyntaxKind::Comment,
        log,
        "2026-12-15T10:00:00Z"
    ));
}
