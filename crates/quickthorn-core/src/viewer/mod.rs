//! Internal viewer engine: windowed text / hex / image-meta over any VFS.
//!
//! [`ViewerSession`] opens a file via [`VfsProvider::metadata`] +
//! [`VfsProvider::read`], never calling [`ReadHandle::read_to_end`] on the
//! product path. Window queries re-open and skip to a sparse index offset
//! (no VFS seek).

mod formatted;
mod hex;
mod image;
mod key_value;
mod markdown;
mod pdf;
mod search;
mod session;
mod syntax;
mod table;
mod text;

#[cfg(test)]
mod search_tests;

pub use hex::{HexRow, HexWindow};
pub use image::{ImageFormat, ImageInfo};
pub use pdf::{
    run_pdf_worker_if_requested, PdfCancellation, PdfPreviewPort, ProcessPdfPreviewPort,
};
pub use quickthorn_api::{
    DocumentPreview, MarkdownAlignment, MarkdownKind, MarkdownNode, MarkdownPreview,
    PreviewFallback, TableWindow,
};
pub use search::{
    NavigationState, SearchCriteria, SearchDirection, SearchMatch, SearchPhase, SearchState,
};
pub(crate) use session::TextSnapshot;
pub use session::{DetectedEncoding, ResolvedMode, ViewerMode, ViewerOpenOptions, ViewerSession};
pub use syntax::{SyntaxKind, SyntaxSpan};
pub use text::{MatchSpan, TextLine, TextWindow};

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{
        Capabilities, DirEntry, FileType, ListOptions, ListingStream, Metadata, ReadHandle,
        ReadSource, VPath, VfsProvider,
    };

    use super::{
        DetectedEncoding, DocumentPreview, ImageFormat, PreviewFallback, ResolvedMode, SyntaxKind,
        ViewerMode, ViewerOpenOptions, ViewerSession,
    };
    use crate::CoreError;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("path")
    }

    fn opts(mode: ViewerMode) -> ViewerOpenOptions {
        ViewerOpenOptions {
            mode,
            chunk_size: 64,
            preview_max: 512 * 1024,
        }
    }

    // --- 1.1 open / refuse-dir ----------------------------------------------

    #[test]
    fn open_small_text_file_activates_session() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\nworld\n")
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/notes.txt"), opts(ViewerMode::Text))
                .expect("open");
        assert_eq!(session.mode(), ResolvedMode::Text);
        assert_eq!(session.file_size(), 12);
        let window = session.query_text_window(0, 10).expect("text window");
        assert_eq!(window.lines.len(), 2);
        assert_eq!(window.lines[0].text, "hello");
        assert_eq!(window.lines[1].text, "world");
    }

    /// first-class-file-preview 1.1: every text window reports how many
    /// lines the session has indexed so far, so a scroll surface can size
    /// itself over the indexed prefix and grow honestly as reading extends
    /// the index. Once exhausted, the count is the file's exact line count.
    #[test]
    fn text_window_reports_indexed_extent() {
        let body: String = (0..100).map(|i| format!("line-{i}\n")).collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/big.txt", body.as_bytes())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/big.txt"), opts(ViewerMode::Text))
                .expect("open");

        let first = session.query_text_window(0, 10).expect("first window");
        assert_eq!(first.lines.len(), 10);
        assert!(
            first.indexed_lines >= 10,
            "the indexed extent covers at least the returned window: {}",
            first.indexed_lines
        );
        assert!(!first.exhausted);

        let deeper = session.query_text_window(50, 10).expect("deeper window");
        assert!(
            deeper.indexed_lines >= 60,
            "reading deeper extends the reported index: {}",
            deeper.indexed_lines
        );
        assert!(deeper.indexed_lines >= first.indexed_lines);

        let last = session.query_text_window(95, 10).expect("tail window");
        assert!(last.exhausted);
        assert_eq!(
            last.indexed_lines, 100,
            "an exhausted index reports the exact line count"
        );
    }

    /// Regression (`e2e/file-preview.spec.ts`, deep scroll): a scroll surface
    /// is sized to the indexed lines and never asks past them. Riding that
    /// edge must reach the end of the file, not gain a line or two per step.
    #[test]
    fn reading_at_the_indexed_edge_reaches_the_end_of_the_file() {
        let body: String = (0..3000)
            .map(|i| format!("let marker_{i} = \"line-{i}\"; // c{i}\n"))
            .collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/big.js", body.as_bytes())
            .build();
        // The product's read size; the tiny one other tests use hides the edge.
        let options = ViewerOpenOptions {
            mode: ViewerMode::Text,
            ..Default::default()
        };
        let mut session = ViewerSession::open(Arc::new(vfs), vp("/big.js"), options).expect("open");

        let mut window = session.query_text_window(0, 100).expect("first window");
        assert!(!window.exhausted, "opening does not read the whole file");
        let mut steps = 0;
        while !window.exhausted && steps < 10 {
            steps += 1;
            let offset = window.indexed_lines - 100;
            window = session.query_text_window(offset, 100).expect("edge window");
        }
        assert!(window.exhausted, "still at line {}", window.indexed_lines);
        assert_eq!(window.indexed_lines, 3000);
        assert_eq!(
            window.lines[99].text,
            "let marker_2999 = \"line-2999\"; // c2999"
        );
    }

    /// Review F3 regression: a newline-terminated N-line file queried with
    /// len in {N, N+1} must not count the phantom start after the final
    /// newline — the old code reported indexed_lines = N+1 with
    /// exhausted = false, giving the frontend's first window (len 100 on a
    /// 99-line file) a phantom blank row and an unfinished scroller.
    #[test]
    fn frontier_window_reports_exact_extent_and_exhaustion() {
        let body: String = (0..99).map(|i| format!("l{i}\n")).collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/n99.txt", body.as_bytes())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/n99.txt"), opts(ViewerMode::Text))
                .expect("open");

        let window = session.query_text_window(0, 100).expect("frontier window");
        assert_eq!(window.lines.len(), 99);
        assert_eq!(window.indexed_lines, 99, "no phantom line in the extent");
        assert!(window.exhausted, "reaching the content end IS exhaustion");

        // len == N exactly: the phantom is held but must not be counted.
        let exact = session.query_text_window(0, 99).expect("exact window");
        assert_eq!(exact.indexed_lines, 99);
        assert!(exact.exhausted);
    }

    /// Re-review R2: the exact-boundary case must hold on a FRESH session
    /// too — the earlier test only passed on index state left by the
    /// preceding wider query. The index looks one entry past the window, so
    /// `len == N` discovers the phantom (and with it, completeness) itself.
    #[test]
    fn fresh_session_exact_len_query_is_exhausted() {
        let body: String = (0..99).map(|i| format!("l{i}\n")).collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/n99.txt", body.as_bytes())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/n99.txt"), opts(ViewerMode::Text))
                .expect("open");

        let exact = session.query_text_window(0, 99).expect("exact window");
        assert_eq!(exact.lines.len(), 99);
        assert_eq!(exact.indexed_lines, 99);
        assert!(exact.exhausted, "nothing remains past line 98");
    }

    /// Review F7 (task 1.1's promised byte-position coverage): a window at a
    /// non-zero offset over multi-byte lines reports each line's absolute
    /// byte offset, consistent with the bytes preceding it.
    #[test]
    fn text_window_byte_offsets_are_absolute_with_multibyte_lines() {
        // "é" is 2 bytes in UTF-8; each line is "éé\n" = 5 bytes.
        let body: String = (0..10).map(|_| "éé\n").collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/mb.txt", body.as_bytes())
            .build();
        let mut session = ViewerSession::open(Arc::new(vfs), vp("/mb.txt"), opts(ViewerMode::Text))
            .expect("open");
        let window = session.query_text_window(4, 3).expect("offset window");
        assert_eq!(window.lines[0].line_index, 4);
        assert_eq!(window.lines[0].byte_offset, 20, "4 lines x 5 bytes before");
        assert_eq!(window.lines[1].byte_offset, 25);
        assert_eq!(window.lines[2].byte_offset, 30);
    }

    /// Review F7: hex rows queried at a NON-ZERO row offset carry the exact
    /// byte offset of their region (internal-viewer delta scenario).
    #[test]
    fn hex_window_at_nonzero_offset_reports_byte_positions() {
        let bytes: Vec<u8> = (0..=200u8).collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/data.bin", bytes.as_slice())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/data.bin"), opts(ViewerMode::Hex))
                .expect("open");
        let window = session.query_hex_window(5, 3).expect("hex window");
        assert_eq!(window.rows[0].offset, 5 * 16);
        assert_eq!(window.rows[1].offset, 6 * 16);
        assert!(window.rows[0].hex.starts_with("50 51 52"));
    }

    #[test]
    fn directory_open_is_refused_with_typed_error() {
        let vfs = FakeVfs::builder().dir("/").dir("/docs").build();
        let err = match ViewerSession::open(Arc::new(vfs), vp("/docs"), opts(ViewerMode::Auto)) {
            Ok(_) => panic!("directory must be refused"),
            Err(e) => e,
        };
        match err {
            CoreError::Vfs(quickthorn_vfs::VfsError::IsADirectory { path }) => {
                assert!(path.contains("docs"), "path={path}");
            }
            other => panic!("expected IsADirectory, got {other:?}"),
        }
    }

    // --- 1.2 text windows / encoding / bounded buffers ----------------------

    #[test]
    fn utf8_text_window_reports_utf8_encoding() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", "café\n")
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/a.txt"), opts(ViewerMode::Text)).expect("open");
        let window = session.query_text_window(0, 5).expect("window");
        assert_eq!(window.lines[0].text, "café");
        assert_eq!(session.encoding(), Some(DetectedEncoding::Utf8));
    }

    #[test]
    fn bom_aware_utf8_strips_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"line1\nline2\n");
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/bom.txt", bytes)
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/bom.txt"), opts(ViewerMode::Text))
                .expect("open");
        let window = session.query_text_window(0, 10).expect("window");
        assert_eq!(window.lines[0].text, "line1");
        assert_eq!(session.encoding(), Some(DetectedEncoding::Utf8));
    }

    #[test]
    fn invalid_utf8_reports_lossy_and_returns_window() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/bin.txt", b"ok\xff\nmore\n".as_slice())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/bin.txt"), opts(ViewerMode::Text))
                .expect("open");
        let window = session.query_text_window(0, 10).expect("window");
        assert!(!window.lines.is_empty());
        assert_eq!(session.encoding(), Some(DetectedEncoding::Utf8Lossy));
        assert!(
            window.lines[0].text.contains('�') || window.lines[0].text.contains("ok"),
            "lossy decode must still yield text, got {:?}",
            window.lines[0].text
        );
    }

    #[test]
    fn text_window_pages_at_most_n_lines() {
        let body = (0..20)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/many.txt", body)
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/many.txt"), opts(ViewerMode::Text))
                .expect("open");
        let window = session.query_text_window(0, 5).expect("window");
        assert!(window.lines.len() <= 5);
        assert_eq!(window.lines.len(), 5);
        assert_eq!(window.lines[0].text, "line0");
        assert_eq!(window.lines[4].text, "line4");
    }

    #[test]
    fn large_fakevfs_zeros_use_bounded_buffers() {
        let max_buf = Arc::new(AtomicUsize::new(0));
        let inner = FakeVfs::builder()
            .dir("/")
            // 1024 chunks, 128x the preview cap: no whole-file read passes as bounded.
            .file("/huge.log", 64 * 1024 * 1024)
            .build();
        let provider = Arc::new(ChunkSpyProvider {
            inner: Arc::new(inner),
            max_buf: Arc::clone(&max_buf),
            bytes_read: Arc::default(),
        });
        let chunk_size = 64 * 1024;
        let mut session = ViewerSession::open(
            provider,
            vp("/huge.log"),
            ViewerOpenOptions {
                mode: ViewerMode::Text,
                chunk_size,
                preview_max: 512 * 1024,
            },
        )
        .expect("open");
        // One line is enough: the zeros file has no newline, so even this
        // scans the whole stream for the end of the first line.
        let window = session.query_text_window(0, 1).expect("first window");
        assert_eq!(window.lines.len(), 1);
        let observed = max_buf.load(Ordering::SeqCst);
        assert!(
            observed > 0 && observed <= chunk_size,
            "viewer must read via bounded buffers (≤ {chunk_size}), observed max {observed}"
        );
    }

    #[test]
    fn mid_file_text_window_uses_bounded_buffers() {
        // ~256 KiB of short lines so a mid-file window must skip past the
        // first chunks without ever allocating the whole file.
        let line = "abcdefghijklmnopqrstuvwxyz012345\n"; // 33 bytes
        let repeat = (256 * 1024) / line.len();
        let body = line.repeat(repeat);
        let total_lines = body.lines().count() as u64;

        let max_buf = Arc::new(AtomicUsize::new(0));
        let inner = FakeVfs::builder()
            .dir("/")
            .file_with_content("/mid.txt", body)
            .build();
        let provider = Arc::new(ChunkSpyProvider {
            inner: Arc::new(inner),
            max_buf: Arc::clone(&max_buf),
            bytes_read: Arc::default(),
        });
        let chunk_size = 4 * 1024;
        let mut session = ViewerSession::open(
            provider,
            vp("/mid.txt"),
            ViewerOpenOptions {
                mode: ViewerMode::Text,
                chunk_size,
                preview_max: 512 * 1024,
            },
        )
        .expect("open");

        let start = total_lines / 2;
        let window = session.query_text_window(start, 4).expect("mid window");
        assert_eq!(window.lines.len(), 4);
        let observed = max_buf.load(Ordering::SeqCst);
        assert!(
            observed > 0 && observed <= chunk_size,
            "mid-file query must stay bounded (≤ {chunk_size}), observed {observed}"
        );
    }

    // --- 1.3 hex ------------------------------------------------------------

    #[test]
    fn hex_window_at_offset_reflects_bytes() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/data.bin", b"Hello, Quickthorn!\n".as_slice())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/data.bin"), opts(ViewerMode::Hex))
                .expect("open");
        assert_eq!(session.mode(), ResolvedMode::Hex);
        let window = session.query_hex_window(0, 2).expect("hex");
        assert!(!window.rows.is_empty());
        assert_eq!(window.rows[0].offset, 0);
        assert!(
            window.rows[0].hex.contains("48") && window.rows[0].ascii.contains('H'),
            "row={:?}",
            window.rows[0]
        );
    }

    #[test]
    fn set_mode_to_hex_then_query_hex() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/x.txt", b"ABC".as_slice())
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/x.txt"), opts(ViewerMode::Text)).expect("open");
        session.set_mode(ViewerMode::Hex).expect("set_mode");
        assert_eq!(session.mode(), ResolvedMode::Hex);
        let window = session.query_hex_window(0, 1).expect("hex");
        assert_eq!(window.rows.len(), 1);
        assert!(window.rows[0].ascii.contains('A'));
    }

    // --- 1.4 image ----------------------------------------------------------

    #[test]
    fn jpeg_dimensions_from_minimal_fixture() {
        // SOI + SOF0 (baseline) with 4×5, then EOI.
        let mut jpeg = vec![0xFF, 0xD8]; // SOI
        jpeg.extend_from_slice(&[
            0xFF, 0xC0, // SOF0
            0x00, 0x0B, // length
            0x08, // precision
            0x00, 0x05, // height
            0x00, 0x04, // width
            0x01, 0x11, 0x00, // 1 component
        ]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]); // EOI
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/tiny.jpg", jpeg)
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/tiny.jpg"), opts(ViewerMode::Image))
                .expect("open");
        let info = session.image_info().expect("info").expect("some");
        assert_eq!(info.format, ImageFormat::Jpeg);
        assert_eq!((info.width, info.height), (4, 5));
    }

    #[test]
    fn png_dimensions_from_minimal_fixture() {
        let png = minimal_png_2x3();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/tiny.png", png)
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/tiny.png"), opts(ViewerMode::Image))
                .expect("open");
        assert_eq!(session.mode(), ResolvedMode::Image);
        let info = session.image_info().expect("info").expect("some");
        assert_eq!(info.format, ImageFormat::Png);
        assert_eq!(info.width, 2);
        assert_eq!(info.height, 3);
        assert!(
            info.preview.is_some(),
            "tiny PNG under preview threshold should include preview bytes"
        );
    }

    #[test]
    fn large_image_is_metadata_only() {
        // Valid PNG header + IHDR; provider reports size above threshold.
        let png = minimal_png_2x3();
        let max_buf = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(LargeImageProvider {
            png_header: png,
            reported_size: 600 * 1024,
            max_buf: Arc::clone(&max_buf),
        });
        let mut session = ViewerSession::open(
            provider,
            vp("/big.png"),
            ViewerOpenOptions {
                mode: ViewerMode::Image,
                chunk_size: 8 * 1024,
                preview_max: 512 * 1024,
            },
        )
        .expect("open");
        let info = session.image_info().expect("info").expect("some");
        assert_eq!(info.format, ImageFormat::Png);
        assert_eq!((info.width, info.height), (2, 3));
        assert!(
            info.preview.is_none(),
            "above preview threshold must be metadata-only"
        );
        let observed = max_buf.load(Ordering::SeqCst);
        assert!(
            observed > 0 && observed <= 8 * 1024,
            "image sniff must use bounded reads, observed {observed}"
        );
    }

    #[test]
    fn auto_mode_prefers_image_on_png_magic() {
        let png = minimal_png_2x3();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/pic.png", png)
            .build();
        let session = ViewerSession::open(Arc::new(vfs), vp("/pic.png"), opts(ViewerMode::Auto))
            .expect("open");
        assert_eq!(session.mode(), ResolvedMode::Image);
    }

    // --- 1.5 syntax ---------------------------------------------------------

    #[test]
    fn known_extension_may_include_syntax_spans() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/main.rs", "fn main() {\n    let x = 1;\n}\n")
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/main.rs"), opts(ViewerMode::Text))
                .expect("open");
        let window = session.query_text_window(0, 10).expect("window");
        assert!(!window.lines.is_empty());
        assert!(
            !window.spans.is_empty(),
            "`.rs` window should include best-effort spans"
        );
        assert!(
            window.spans.iter().any(|s| s.kind == SyntaxKind::Keyword),
            "expected at least one keyword span, got {:?}",
            window.spans
        );
    }

    #[test]
    fn unknown_extension_stays_plain() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/data.xyz", "fn not_rust\n")
            .build();
        let mut session =
            ViewerSession::open(Arc::new(vfs), vp("/data.xyz"), opts(ViewerMode::Text))
                .expect("open");
        let window = session.query_text_window(0, 10).expect("window");
        assert_eq!(window.lines[0].text, "fn not_rust");
        assert!(
            window.spans.is_empty(),
            "unknown extension must not require spans"
        );
    }

    #[test]
    fn filename_compound_and_shebang_detection_highlights_without_extra_reads() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/.env", "# dev\nPORT=4000\nENABLED=true\n")
            .file_with_content("/.env.example", "# sample\nHOST=localhost\n")
            .file_with_content("/env.production.example", "# prod\nMODE=production\n")
            .file_with_content("/sample.env", "# alt\nDEBUG=false\n")
            .file_with_content("/Dockerfile", "# base\nFROM rust:1.80\nRUN cargo build\n")
            .file_with_content("/Makefile", "# build\nbuild:\n\techo \"ok\"\n")
            .file_with_content("/Cargo.lock", "# lock\nversion = 3\n")
            .file_with_content("/.gitignore", "# ignore\ntarget/\n")
            .file_with_content("/.editorconfig", "# style\n[*.rs]\nindent_size = 4\n")
            .file_with_content(
                "/run-tool",
                "#!/usr/bin/env python3\ndef main():\n    return 1\n",
            )
            .build();
        let vfs: Arc<dyn VfsProvider + Send + Sync> = Arc::new(vfs);

        for path in [
            "/.env",
            "/.env.example",
            "/env.production.example",
            "/sample.env",
            "/Dockerfile",
            "/Makefile",
            "/Cargo.lock",
            "/.gitignore",
            "/.editorconfig",
            "/run-tool",
        ] {
            let mut session =
                ViewerSession::open(Arc::clone(&vfs), vp(path), opts(ViewerMode::Text))
                    .expect("open");
            let window = session.query_text_window(0, 10).expect("window");
            assert!(
                !window.spans.is_empty(),
                "{path} should detect a syntax language and emit spans"
            );
        }
    }

    // --- document-kind detection ---------------------------------------------

    /// A `.pdf` opened in auto mode carries the `pdf` document kind and
    /// still resolves to hex — detection must not change mode resolution.
    /// The fixture is NUL-dense so the existing (unchanged) binary
    /// heuristic actually lands on hex, proving detection rides alongside
    /// resolution rather than replacing it.
    #[test]
    fn pdf_open_carries_document_kind_and_keeps_existing_mode_resolution() {
        let mut body = b"%PDF-1.4\n".to_vec();
        body.extend(std::iter::repeat_n(0u8, 64));
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/report.pdf", body)
            .build();
        let session = ViewerSession::open(Arc::new(vfs), vp("/report.pdf"), opts(ViewerMode::Auto))
            .expect("open");
        assert_eq!(
            session.document_kind(),
            Some("pdf"),
            "a .pdf must report the pdf document kind"
        );
        assert_eq!(
            session.mode(),
            ResolvedMode::Hex,
            "document-kind detection must not change auto mode resolution"
        );
    }

    /// UX-07: a `0x00..=0xFF` ramp has a single NUL — far below the old
    /// one-in-eight NUL threshold — but is binary, so Auto must pick Hex.
    #[test]
    fn auto_mode_opens_byte_ramp_with_one_nul_as_hex() {
        let ramp: Vec<u8> = (0..=255u8).collect();
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/sample.bin", ramp)
            .build();
        let session = ViewerSession::open(Arc::new(vfs), vp("/sample.bin"), opts(ViewerMode::Auto))
            .expect("open");
        assert_eq!(session.mode(), ResolvedMode::Hex);
    }

    /// UX-07: NUL-free content dense with C0 controls is binary too, while
    /// ordinary text with tabs, CRLF and ANSI escapes stays text.
    #[test]
    fn auto_mode_uses_control_ratio_and_keeps_text_with_tabs_and_escapes() {
        let controls: Vec<u8> = (1..32u8).cycle().take(300).collect();
        let text = "col\tvalue\r\n\x1b[31mred\x1b[0m line\r\nplain ascii text here\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/controls.dat", controls)
            .file_with_content("/log.txt", text)
            .build();
        let vfs = Arc::new(vfs);
        let binary = ViewerSession::open(
            Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
            vp("/controls.dat"),
            opts(ViewerMode::Auto),
        )
        .expect("open controls");
        assert_eq!(binary.mode(), ResolvedMode::Hex);
        let textual =
            ViewerSession::open(vfs, vp("/log.txt"), opts(ViewerMode::Auto)).expect("open text");
        assert_eq!(textual.mode(), ResolvedMode::Text);
    }

    /// An ordinary `.txt` file reports no document kind.
    #[test]
    fn txt_open_reports_no_document_kind() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\n")
            .build();
        let session = ViewerSession::open(Arc::new(vfs), vp("/notes.txt"), opts(ViewerMode::Auto))
            .expect("open");
        assert_eq!(session.document_kind(), None);
    }

    /// The full curated list maps to its documented stable identifiers.
    #[test]
    fn curated_document_extensions_map_to_stable_identifiers() {
        let cases: &[(&str, &str)] = &[
            ("a.pdf", "pdf"),
            ("a.doc", "word"),
            ("a.docx", "word"),
            ("a.xls", "excel"),
            ("a.xlsx", "excel"),
            ("a.ppt", "powerpoint"),
            ("a.pptx", "powerpoint"),
            ("a.odt", "opendocument"),
            ("a.ods", "opendocument"),
            ("a.odp", "opendocument"),
            ("a.epub", "epub"),
        ];
        for (name, expected) in cases {
            let path = format!("/{name}");
            let vfs = FakeVfs::builder()
                .dir("/")
                .file_with_content(path.as_str(), "irrelevant content")
                .build();
            let session = ViewerSession::open(Arc::new(vfs), vp(&path), opts(ViewerMode::Auto))
                .expect("open");
            assert_eq!(
                session.document_kind(),
                Some(*expected),
                "{name} must map to {expected}"
            );
        }
    }

    // --- fixtures / doubles -------------------------------------------------

    /// Minimal valid 2×3 PNG (IHDR + IEND).
    fn minimal_png_2x3() -> Vec<u8> {
        fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(data);
            let mut crc_input = Vec::with_capacity(4 + data.len());
            crc_input.extend_from_slice(tag);
            crc_input.extend_from_slice(data);
            out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
            out
        }

        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&3u32.to_be_bytes()); // height
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // bit depth, truecolor, …
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"IEND", &[]));
        png
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
                crc = (crc >> 1) ^ mask;
            }
        }
        !crc
    }

    #[test]
    fn viewer_preview_oversized_markdown_needs_no_preview_reads() {
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(ChunkSpyProvider {
            inner: Arc::new(
                FakeVfs::builder()
                    .dir("/")
                    .file("/large.md", super::markdown::MAX_MARKDOWN_BYTES + 1)
                    .build(),
            ),
            max_buf: Arc::default(),
            bytes_read: Arc::clone(&bytes_read),
        });
        let session = ViewerSession::open(provider, vp("/large.md"), opts(ViewerMode::Text))
            .expect("open Markdown");
        let before = bytes_read.load(Ordering::SeqCst);
        assert_eq!(
            session.query_markdown_preview().expect("fallback"),
            DocumentPreview::RawText(PreviewFallback::MarkdownTooLarge)
        );
        assert_eq!(bytes_read.load(Ordering::SeqCst), before);
    }

    #[test]
    fn viewer_preview_reads_only_a_small_prefix_of_a_large_table() {
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let max_buf = Arc::new(AtomicUsize::new(0));
        let mut body = "id,name\n".to_owned();
        body.push_str(&"1,a-big-test-row\n".repeat(300_000));
        let provider = Arc::new(ChunkSpyProvider {
            inner: Arc::new(
                FakeVfs::builder()
                    .dir("/")
                    .file_with_content("/large.csv", body)
                    .build(),
            ),
            max_buf: Arc::clone(&max_buf),
            bytes_read: Arc::clone(&bytes_read),
        });
        let chunk_size = 4096;
        let mut session = ViewerSession::open(
            provider,
            vp("/large.csv"),
            ViewerOpenOptions {
                mode: ViewerMode::Text,
                chunk_size,
                ..ViewerOpenOptions::default()
            },
        )
        .expect("open table");
        let before = bytes_read.load(Ordering::SeqCst);
        let DocumentPreview::Ready(window) =
            session.query_table_window(0, 3, 1, 1).expect("window")
        else {
            panic!("valid CSV should render");
        };
        assert_eq!(window.rows, vec![vec!["a-big-test-row"]; 3]);
        assert_eq!(window.header, Some(vec!["name".to_owned()]));
        let read = bytes_read.load(Ordering::SeqCst) - before;
        assert!(read > 0 && read <= super::table::SNIFF_BYTES + chunk_size);
        assert!(max_buf.load(Ordering::SeqCst) <= chunk_size);
    }

    #[test]
    fn viewer_preview_tsv_streams_a_multiline_record_and_rewinds_by_row() {
        let note = format!("{}\nsecond\tline", "x".repeat(17 * 1024));
        let body = format!("number\tnote\r\n1\t\"{note}\"\r\n2\tlast");
        let provider = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/sample.tsv", body)
                .build(),
        );
        let mut session = ViewerSession::open(provider, vp("/sample.tsv"), opts(ViewerMode::Text))
            .expect("open TSV");
        let DocumentPreview::Ready(later) =
            session.query_table_window(1, 1, 1, 1).expect("later row")
        else {
            panic!("valid TSV should render");
        };
        assert_eq!(later.delimiter, '\t');
        assert_eq!(later.rows, vec![vec!["last"]]);
        let DocumentPreview::Ready(earlier) =
            session.query_table_window(0, 1, 1, 1).expect("rewind")
        else {
            panic!("valid TSV should render");
        };
        assert_eq!(earlier.rows, vec![vec![note]]);
    }

    #[test]
    fn viewer_preview_refuses_csv_records_over_the_byte_cap() {
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let mut body = "number,note\n1,\"".to_owned();
        body.push_str(&"x".repeat(400_000));
        let provider = Arc::new(ChunkSpyProvider {
            inner: Arc::new(
                FakeVfs::builder()
                    .dir("/")
                    .file_with_content("/huge.csv", body)
                    .build(),
            ),
            max_buf: Arc::default(),
            bytes_read: Arc::clone(&bytes_read),
        });
        let mut session = ViewerSession::open(
            provider,
            vp("/huge.csv"),
            ViewerOpenOptions {
                mode: ViewerMode::Text,
                chunk_size: 4096,
                ..ViewerOpenOptions::default()
            },
        )
        .expect("open oversized CSV");
        let before = bytes_read.load(Ordering::SeqCst);
        assert_eq!(
            session.query_table_window(0, 1, 0, 2).expect("fallback"),
            DocumentPreview::RawText(PreviewFallback::TableRecordLimit)
        );
        assert!(bytes_read.load(Ordering::SeqCst) - before < 280 * 1024);
        assert_eq!(
            session.query_text_window(0, 1).expect("raw window").lines[0].text,
            "number,note"
        );
    }

    struct ChunkSpyProvider {
        inner: Arc<FakeVfs>,
        max_buf: Arc<AtomicUsize>,
        bytes_read: Arc<AtomicUsize>,
    }

    impl VfsProvider for ChunkSpyProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.inner.list(path, opts)
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
            self.inner.metadata(path)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            let inner = self.inner.read(path)?;
            Ok(ReadHandle::new(Box::new(SpyRead {
                inner,
                max_buf: Arc::clone(&self.max_buf),
                bytes_read: Arc::clone(&self.bytes_read),
            })))
        }
    }

    struct SpyRead {
        inner: ReadHandle,
        max_buf: Arc<AtomicUsize>,
        bytes_read: Arc<AtomicUsize>,
    }

    impl ReadSource for SpyRead {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            self.max_buf.fetch_max(buf.len(), Ordering::SeqCst);
            let read = self.inner.read(buf)?;
            self.bytes_read.fetch_add(read, Ordering::SeqCst);
            Ok(read)
        }
    }

    /// Reports a large size while streaming a small PNG header then zeros.
    struct LargeImageProvider {
        png_header: Vec<u8>,
        reported_size: u64,
        max_buf: Arc<AtomicUsize>,
    }

    impl VfsProvider for LargeImageProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                read: true,
                metadata: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            if path.segments().is_empty() {
                Ok(ListingStream::from_entries(vec![DirEntry {
                    name: quickthorn_vfs::VfsName::from("big.png"),
                    metadata: Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: FileType::File,
                        is_hidden: false,
                        size: self.reported_size,
                        mtime: None,
                        extras: None,
                    },
                }]))
            } else {
                Ok(ListingStream::from_entries(vec![]))
            }
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
            if path.display() == "/big.png" {
                Ok(Metadata {
                    attributes: Default::default(),
                    object_identity: None,
                    file_type: FileType::File,
                    is_hidden: false,
                    size: self.reported_size,
                    mtime: None,
                    extras: None,
                })
            } else {
                Err(quickthorn_vfs::VfsError::NotFound {
                    path: path.display(),
                })
            }
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            if path.display() != "/big.png" {
                return Err(quickthorn_vfs::VfsError::NotFound {
                    path: path.display(),
                });
            }
            Ok(ReadHandle::new(Box::new(PaddedPngSource {
                header: self.png_header.clone(),
                remaining_zeros: self
                    .reported_size
                    .saturating_sub(self.png_header.len() as u64),
                pos: 0,
                max_buf: Arc::clone(&self.max_buf),
            })))
        }
    }

    struct PaddedPngSource {
        header: Vec<u8>,
        remaining_zeros: u64,
        pos: usize,
        max_buf: Arc<AtomicUsize>,
    }

    impl ReadSource for PaddedPngSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            self.max_buf.fetch_max(buf.len(), Ordering::SeqCst);
            if self.pos < self.header.len() {
                let take = buf.len().min(self.header.len() - self.pos);
                buf[..take].copy_from_slice(&self.header[self.pos..self.pos + take]);
                self.pos += take;
                return Ok(take);
            }
            let take = (buf.len() as u64).min(self.remaining_zeros) as usize;
            buf[..take].fill(0);
            self.remaining_zeros -= take as u64;
            Ok(take)
        }
    }

    #[test]
    fn key_value_preview_parses_dotenv_ini_and_enforces_caps() {
        let env_body = "# dev\nPORT=4000\nENABLED=true\nURL=mongodb://127.0.0.1:27017/app\nEMPTY=\nQUOTED=\"hello world\" # inline\nexport FOO=bar\n";
        let ini_body = "# editor\n[*.rs]\nindent_size = 4\ncolor: #fff\n";
        let huge = vec![b'a'; 1_100_000];
        let vfs: Arc<dyn VfsProvider + Send + Sync> = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/.env", env_body)
                .file_with_content("/.editorconfig", ini_body)
                .file_with_content("/big.env", huge)
                .file_with_content("/bad.env", vec![0xFF, 0xFE, b'A', b'=', b'1'])
                .build(),
        );

        let session = ViewerSession::open(Arc::clone(&vfs), vp("/.env"), opts(ViewerMode::Text))
            .expect("open .env");
        let DocumentPreview::Ready(kv) = session.query_key_value_preview().expect("kv") else {
            panic!("expected ready key-value preview");
        };
        assert_eq!(kv.format, quickthorn_api::KeyValueFormat::Dotenv);
        assert_eq!(kv.sections.len(), 1);
        assert!(matches!(
            &kv.sections[0].items[0],
            quickthorn_api::KeyValueItem::Comment { text } if text == "dev"
        ));
        assert!(kv.sections[0].items.iter().any(|item| matches!(
            item,
            quickthorn_api::KeyValueItem::Entry {
                key,
                value,
                value_kind: quickthorn_api::KeyValueKind::Number,
                ..
            } if key == "PORT" && value == "4000"
        )));
        assert!(kv.sections[0].items.iter().any(|item| matches!(
            item,
            quickthorn_api::KeyValueItem::Entry {
                key,
                value,
                value_kind: quickthorn_api::KeyValueKind::Url,
                ..
            } if key == "URL" && value == "mongodb://127.0.0.1:27017/app"
        )));
        assert!(kv.sections[0].items.iter().any(|item| matches!(
            item,
            quickthorn_api::KeyValueItem::Entry {
                key,
                value,
                value_kind: quickthorn_api::KeyValueKind::Empty,
                ..
            } if key == "EMPTY" && value.is_empty()
        )));
        assert!(kv.sections[0].items.iter().any(|item| matches!(
            item,
            quickthorn_api::KeyValueItem::Entry {
                key,
                value,
                value_kind: quickthorn_api::KeyValueKind::Quoted,
                ..
            } if key == "QUOTED" && value == "\"hello world\""
        )));

        let ini_session = ViewerSession::open(
            Arc::clone(&vfs),
            vp("/.editorconfig"),
            opts(ViewerMode::Text),
        )
        .expect("open .editorconfig");
        let DocumentPreview::Ready(ini) = ini_session.query_key_value_preview().expect("ini")
        else {
            panic!("expected ready ini preview");
        };
        assert_eq!(ini.format, quickthorn_api::KeyValueFormat::Ini);
        assert!(ini
            .sections
            .iter()
            .any(|s| s.title.as_deref() == Some("*.rs")));
        assert!(ini.sections.iter().flat_map(|s| &s.items).any(|item| matches!(
            item,
            quickthorn_api::KeyValueItem::Entry { key, value, .. } if key == "color" && value == "#fff"
        )));

        let big = ViewerSession::open(Arc::clone(&vfs), vp("/big.env"), opts(ViewerMode::Text))
            .expect("open big");
        assert_eq!(
            big.query_key_value_preview().expect("big"),
            DocumentPreview::RawText(PreviewFallback::KeyValueTooLarge)
        );

        let bad = ViewerSession::open(Arc::clone(&vfs), vp("/bad.env"), opts(ViewerMode::Text))
            .expect("open bad");
        assert_eq!(
            bad.query_key_value_preview().expect("bad"),
            DocumentPreview::RawText(PreviewFallback::KeyValueInvalidUtf8)
        );
    }

    #[test]
    fn formatted_preview_pretty_prints_json_jsonc_xml_and_falls_back() {
        let huge = vec![b' '; 1_100_000];
        let vfs: Arc<dyn VfsProvider + Send + Sync> = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/pkg.json", "{\"port\":4000,\"ok\":true}")
                .file_with_content(
                    "/tsconfig.json",
                    "{\n// keep comment\n\"compilerOptions\":{\"strict\":true,}\n}",
                )
                .file_with_content(
                    "/data.xml",
                    "<root><!--\n  hello\n--><child id=\"1\">Rock &amp; Roll</child><tagged\n  id=\"2\">hi</tagged><wrapped>\n  Rock &amp; Roll\n</wrapped><multi>\n  first\n  second\n</multi><cr>one\rtwo</cr><space> </space><empty/></root>",
                )
                .file_with_content("/bad.json", "{bad")
                .file_with_content("/big.json", huge)
                .build(),
        );

        let json_sess =
            ViewerSession::open(Arc::clone(&vfs), vp("/pkg.json"), opts(ViewerMode::Text))
                .expect("open json");
        let DocumentPreview::Ready(json_prev) =
            json_sess.query_formatted_text_preview().expect("json")
        else {
            panic!("expected formatted json");
        };
        assert_eq!(json_prev.language, "json");
        assert!(json_prev.lines.len() >= 4, "minified json must expand");
        assert!(json_prev
            .spans
            .iter()
            .any(|s| s.kind == quickthorn_api::ViewSyntaxKind::Key));

        let jsonc_sess = ViewerSession::open(
            Arc::clone(&vfs),
            vp("/tsconfig.json"),
            opts(ViewerMode::Text),
        )
        .expect("open tsconfig");
        let DocumentPreview::Ready(jsonc_prev) =
            jsonc_sess.query_formatted_text_preview().expect("jsonc")
        else {
            panic!("expected formatted jsonc");
        };
        assert!(
            jsonc_prev
                .lines
                .iter()
                .any(|l| l.contains("// keep comment")),
            "jsonc comment must be preserved: {:?}",
            jsonc_prev.lines
        );

        let xml_sess =
            ViewerSession::open(Arc::clone(&vfs), vp("/data.xml"), opts(ViewerMode::Text))
                .expect("open xml");
        let DocumentPreview::Ready(xml_prev) =
            xml_sess.query_formatted_text_preview().expect("xml")
        else {
            panic!("expected formatted xml");
        };
        assert_eq!(xml_prev.language, "xml");
        assert!(xml_prev
            .lines
            .iter()
            .any(|l| l.contains("<child id=\"1\">Rock &amp; Roll</child>")));
        assert!(xml_prev.lines.iter().any(|l| l.trim() == "hello"));
        assert!(xml_prev
            .lines
            .iter()
            .any(|l| l.trim() == "id=\"2\">hi</tagged>"));
        assert!(xml_prev
            .lines
            .iter()
            .any(|l| l.contains("<wrapped>Rock &amp; Roll</wrapped>")));
        assert!(xml_prev.lines.iter().any(|l| l.trim() == "first"));
        assert!(xml_prev.lines.iter().any(|l| l.trim() == "second"));
        assert!(xml_prev.lines.iter().any(|l| l.trim() == "one"));
        assert!(xml_prev.lines.iter().any(|l| l.trim() == "two"));
        assert!(xml_prev
            .lines
            .iter()
            .all(|l| !l.contains('\n') && !l.contains('\r')));
        assert!(xml_prev
            .lines
            .iter()
            .any(|l| l.contains("<space> </space>")));
        assert!(xml_prev.lines.iter().any(|l| l.contains("<empty/>")));

        let bad_sess =
            ViewerSession::open(Arc::clone(&vfs), vp("/bad.json"), opts(ViewerMode::Text))
                .expect("open bad");
        assert_eq!(
            bad_sess.query_formatted_text_preview().expect("bad"),
            DocumentPreview::RawText(PreviewFallback::FormattedInvalidSyntax)
        );

        let big_sess =
            ViewerSession::open(Arc::clone(&vfs), vp("/big.json"), opts(ViewerMode::Text))
                .expect("open big");
        assert_eq!(
            big_sess.query_formatted_text_preview().expect("big"),
            DocumentPreview::RawText(PreviewFallback::FormattedTooLarge)
        );
    }

    #[test]
    fn workspace_advertises_rich_preview_and_serves_f3_and_quick_view() {
        let vfs: Arc<dyn VfsProvider + Send + Sync> = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/.env", "PORT=4000\n")
                .file_with_content("/pkg.json", "{\"a\":1}")
                .file_with_content("/events.jsonl", "{\"a\":1}\n")
                .file_with_content("/main.rs", "fn main() {}\n")
                .file_with_content("/readme.md", "# Hi\n")
                .build(),
        );
        let env_s = ViewerSession::open(Arc::clone(&vfs), vp("/.env"), opts(ViewerMode::Auto))
            .expect("env");
        assert_eq!(
            env_s.rich_preview(),
            Some(quickthorn_api::ViewerDocumentKind::KeyValue)
        );
        assert_eq!(env_s.document_kind(), None);

        let json_s = ViewerSession::open(Arc::clone(&vfs), vp("/pkg.json"), opts(ViewerMode::Auto))
            .expect("json");
        assert_eq!(
            json_s.rich_preview(),
            Some(quickthorn_api::ViewerDocumentKind::FormattedText)
        );
        assert_eq!(json_s.document_kind(), None);

        let jsonl_s = ViewerSession::open(
            Arc::clone(&vfs),
            vp("/events.jsonl"),
            opts(ViewerMode::Auto),
        )
        .expect("jsonl");
        assert_eq!(jsonl_s.rich_preview(), None);

        let rs_s = ViewerSession::open(Arc::clone(&vfs), vp("/main.rs"), opts(ViewerMode::Auto))
            .expect("rs");
        assert_eq!(rs_s.rich_preview(), None);

        let md_s = ViewerSession::open(Arc::clone(&vfs), vp("/readme.md"), opts(ViewerMode::Auto))
            .expect("md");
        assert_eq!(
            md_s.rich_preview(),
            Some(quickthorn_api::ViewerDocumentKind::Markdown)
        );

        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(vp("/"), Arc::clone(&vfs));
        let mut ws = crate::Workspace::new(mounts, vp("/"), vp("/")).expect("ws");
        let registry = crate::workspace::commands::build_registry().expect("registry");
        let keymap = crate::default_keymap().expect("keymap");
        crate::dispatch::handle_command(
            &mut ws,
            &registry,
            quickthorn_api::Command::Execute {
                id: "view.open".into(),
                args: serde_json::json!({"path": "/.env"}),
                binding_chord: None,
            },
        )
        .expect("open F3");
        let view_res = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::View { offset: 0, len: 10 },
        )
        .expect("query view");
        let quickthorn_api::QueryResult::View(v) = view_res else {
            panic!("expected View");
        };
        assert_eq!(
            v.rich_preview,
            Some(quickthorn_api::ViewerDocumentKind::KeyValue)
        );
        let prev_res = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::ViewerDocumentPreview {
                target: quickthorn_api::ViewTarget::View,
                kind: quickthorn_api::ViewerDocumentKind::KeyValue,
            },
        )
        .expect("query kv preview");
        assert!(matches!(
            prev_res,
            quickthorn_api::QueryResult::ViewerDocumentPreview(
                quickthorn_api::ViewerDocumentPreview::KeyValue(DocumentPreview::Ready(_))
            )
        ));

        // Quick View path: enable quick view on /.env, then retarget cursor to /pkg.json.
        let wait_tab = |ws: &crate::Workspace| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let session = ws
                .column(ws.active_side())
                .active()
                .file()
                .expect("file")
                .session();
            while !session.is_complete() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(session.is_complete(), "listing never completed");
        };
        let pick_cursor = |ws: &mut crate::Workspace, target_name: &str| {
            let side = ws.active_side();
            let session = ws.column(side).active().file().expect("file").session();
            let total = session.query_window(0, u32::MAX).total;
            let id = (0..total)
                .filter_map(|i| session.id_at(i))
                .find(|&id| session.entry(id).map(|e| e.name).as_deref() == Some(target_name))
                .unwrap_or_else(|| panic!("entry `{target_name}` missing"));
            ws.column_mut(side)
                .active_mut()
                .file_mut()
                .expect("file")
                .set_cursor(Some(id));
            ws.sync_quick_view();
        };

        wait_tab(&ws);
        pick_cursor(&mut ws, ".env");
        crate::dispatch::handle_command(
            &mut ws,
            &registry,
            quickthorn_api::Command::Execute {
                id: "view.quick_toggle".into(),
                args: serde_json::Value::Null,
                binding_chord: None,
            },
        )
        .expect("toggle quick view on");
        let qv_env = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::QuickView { offset: 0, len: 10 },
        )
        .expect("query quick view env");
        let quickthorn_api::QueryResult::View(qv_env_view) = qv_env else {
            panic!("expected QuickView ViewResult");
        };
        assert_eq!(
            qv_env_view.rich_preview,
            Some(quickthorn_api::ViewerDocumentKind::KeyValue)
        );
        let qv_env_prev = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::ViewerDocumentPreview {
                target: quickthorn_api::ViewTarget::QuickView,
                kind: quickthorn_api::ViewerDocumentKind::KeyValue,
            },
        )
        .expect("query quick view kv");
        assert!(matches!(
            qv_env_prev,
            quickthorn_api::QueryResult::ViewerDocumentPreview(
                quickthorn_api::ViewerDocumentPreview::KeyValue(DocumentPreview::Ready(_))
            )
        ));

        pick_cursor(&mut ws, "pkg.json");
        let qv_json = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::QuickView { offset: 0, len: 10 },
        )
        .expect("query quick view json");
        let quickthorn_api::QueryResult::View(qv_json_view) = qv_json else {
            panic!("expected QuickView ViewResult");
        };
        assert_eq!(
            qv_json_view.rich_preview,
            Some(quickthorn_api::ViewerDocumentKind::FormattedText)
        );
        let qv_json_prev = crate::dispatch::handle_query(
            Some(&mut ws),
            &registry,
            &keymap,
            quickthorn_api::Query::ViewerDocumentPreview {
                target: quickthorn_api::ViewTarget::QuickView,
                kind: quickthorn_api::ViewerDocumentKind::FormattedText,
            },
        )
        .expect("query quick view formatted");
        assert!(matches!(
            qv_json_prev,
            quickthorn_api::QueryResult::ViewerDocumentPreview(
                quickthorn_api::ViewerDocumentPreview::FormattedText(DocumentPreview::Ready(_))
            )
        ));
    }
}
