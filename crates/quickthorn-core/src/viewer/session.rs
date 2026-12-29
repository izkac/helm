//! Viewer session: open, mode resolution, window queries.

use std::sync::Arc;

use quickthorn_vfs::{FileType, VPath, VfsError, VfsProvider};

use crate::error::{CoreError, Result};

use super::formatted;
use super::hex::{self, HexWindow};
use super::image::{self, ImageInfo};
use super::key_value;
use super::markdown;
use super::pdf::{PdfJob, PdfSource};
use super::search::{
    NavigationState, SearchAnchor, SearchController, SearchCriteria, SearchDirection,
    SearchRequest, SearchState,
};
use super::syntax;
use super::table::TablePreview;
use super::text::{self, TextWindow};
use super::{DocumentPreview, MarkdownPreview, TableWindow};
use super::{PdfPreviewPort, ProcessPdfPreviewPort};
use quickthorn_api::{
    FormattedTextPreview, KeyValuePreview, PdfPageAction, PdfPreviewSnapshot, ViewerDocumentKind,
};

/// Caller-requested open / switch mode (includes Auto).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerMode {
    Text,
    Hex,
    Image,
    Auto,
}

/// Mode after Auto resolution (no Auto).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedMode {
    Text,
    Hex,
    Image,
}

/// Encoding reported for text windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedEncoding {
    Utf8,
    Utf8Lossy,
}

/// Tunables for opening a viewer session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerOpenOptions {
    pub mode: ViewerMode,
    /// Max bytes per [`quickthorn_vfs::ReadHandle::read`] on the product path.
    pub chunk_size: usize,
    /// Files at or under this size may include raw image preview bytes.
    pub preview_max: u64,
}

impl Default for ViewerOpenOptions {
    fn default() -> Self {
        Self {
            mode: ViewerMode::Auto,
            chunk_size: 64 * 1024,
            preview_max: 512 * 1024,
        }
    }
}

/// Streaming internal viewer over a single VFS file path.
pub struct ViewerSession {
    vfs: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    file_size: u64,
    chunk_size: usize,
    preview_max: u64,
    mode: ResolvedMode,
    encoding: Option<DetectedEncoding>,
    /// Byte offset of the first content byte (0, or 3 after a UTF-8 BOM).
    content_start: u64,
    /// Sparse line-start byte offsets (absolute file offsets), built on demand.
    line_index: Vec<u64>,
    /// True once the line index has reached EOF.
    line_index_complete: bool,
    /// Cached image meta (sniffed once).
    image_cache: Option<Option<ImageInfo>>,
    /// File-name extension (lowered, without dot) for table/document detection.
    extension: String,
    /// Detected syntax language from basename, compound pattern, extension, or shebang.
    language: Option<syntax::LanguageId>,
    /// Stable document-kind identifier detected from a curated extension
    /// list at open (`pdf`, `word`, `excel`, `powerpoint`, `opendocument`,
    /// `epub`), or `None` outside that list. Detection reads only the
    /// extension already computed for `syntax` — no extra content read —
    /// and never influences [`Self::resolve_mode`].
    document_kind: Option<&'static str>,
    /// Streaming table cursor, created only when a table window is requested.
    table: Option<TablePreview>,
    pdf_job: Option<PdfJob>,
    pdf_port: Arc<dyn PdfPreviewPort>,
    pdf_page_count: Option<u32>,
    /// One cancellable worker for the current search generation.
    search: Option<SearchController>,
    /// Shared monotonic source for search landings and goto-line targets.
    next_navigation_revision: u64,
    /// Last successful explicit goto-line target.
    navigation: Option<NavigationState>,
}

/// One coherent text query result. Match spans, search state, and navigation
/// are all derived from the same search-controller snapshot.
pub(crate) struct TextSnapshot {
    pub window: TextWindow,
    pub search: Option<SearchState>,
    pub navigation: Option<NavigationState>,
}

impl ViewerSession {
    /// Open `path` for viewing. Directories and unreadable paths return a typed error.
    pub fn open(
        vfs: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        opts: ViewerOpenOptions,
    ) -> Result<Self> {
        let chunk_size = opts.chunk_size.max(1);
        let meta = vfs.metadata(&path)?;
        if matches!(meta.file_type, FileType::Dir) {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            }
            .into());
        }

        let filename = path
            .segments()
            .last()
            .map(|n| n.display())
            .unwrap_or_default();
        let extension = filename
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let language = syntax::detect_filename(&filename);

        let mut session = Self {
            vfs,
            path,
            file_size: meta.size,
            chunk_size,
            preview_max: opts.preview_max,
            mode: ResolvedMode::Text,
            encoding: None,
            content_start: 0,
            line_index: Vec::new(),
            line_index_complete: false,
            image_cache: None,
            document_kind: document_kind_for_extension(&extension),
            extension,
            language,
            table: None,
            pdf_job: None,
            pdf_port: Arc::new(ProcessPdfPreviewPort),
            pdf_page_count: None,
            search: None,
            next_navigation_revision: 0,
            navigation: None,
        };

        session.mode = session.resolve_mode(opts.mode)?;
        if matches!(session.mode, ResolvedMode::Text) {
            session.detect_bom_and_encoding()?;
        }
        Ok(session)
    }

    pub fn mode(&self) -> ResolvedMode {
        self.mode
    }

    pub fn file_size(&self) -> u64 {
        self.file_size
    }

    pub fn encoding(&self) -> Option<DetectedEncoding> {
        self.encoding
    }

    pub fn path(&self) -> &VPath {
        &self.path
    }

    /// Stable document-kind identifier detected at open from a curated
    /// extension list, or `None` for paths outside it. Never changes for
    /// the life of the session (only [`Self::open`] recomputes it).
    pub fn document_kind(&self) -> Option<&'static str> {
        self.document_kind
    }

    /// Core-advertised rich preview kind when `Query::ViewerDocumentPreview`
    /// is available for this file (`Markdown`, `Pdf`, `KeyValue`, or
    /// `FormattedText`), or `None` when the file uses raw text, hex, or table.
    pub fn rich_preview(&self) -> Option<ViewerDocumentKind> {
        if self.document_kind == Some("pdf") {
            return Some(ViewerDocumentKind::Pdf);
        }
        match self.language {
            Some(syntax::LanguageId::Markdown) => Some(ViewerDocumentKind::Markdown),
            Some(
                syntax::LanguageId::Dotenv
                | syntax::LanguageId::Ini
                | syntax::LanguageId::Properties,
            ) => Some(ViewerDocumentKind::KeyValue),
            Some(
                syntax::LanguageId::Json | syntax::LanguageId::Jsonc | syntax::LanguageId::Xml,
            ) if self.supports_formatted_preview() => Some(ViewerDocumentKind::FormattedText),
            _ => None,
        }
    }

    pub(super) fn language(&self) -> Option<syntax::LanguageId> {
        self.language
    }

    pub(super) fn supports_formatted_preview(&self) -> bool {
        if matches!(
            self.extension.as_str(),
            "jsonl" | "ndjson" | "svg" | "plist"
        ) {
            return false;
        }
        matches!(
            self.language,
            Some(syntax::LanguageId::Json | syntax::LanguageId::Jsonc | syntax::LanguageId::Xml)
        )
    }

    /// Parse a bounded Markdown file into safe, structured content.
    pub fn query_markdown_preview(&self) -> Result<DocumentPreview<MarkdownPreview>> {
        markdown::preview(self)
    }

    /// Parse a bounded key-value config file (`.env*`, `.ini`, `.properties`, `.editorconfig`).
    pub fn query_key_value_preview(&self) -> Result<DocumentPreview<KeyValuePreview>> {
        key_value::preview(self)
    }

    /// Pretty-print a bounded JSON, JSONC, or XML file with syntax spans.
    pub fn query_formatted_text_preview(&self) -> Result<DocumentPreview<FormattedTextPreview>> {
        formatted::preview(self)
    }

    /// Snapshot of the current PDF page. The first query starts page one.
    pub fn query_pdf_preview(&mut self) -> PdfPreviewSnapshot {
        if self.pdf_job.is_none() {
            self.navigate_pdf(PdfPageAction::Goto { page: 1 });
        }
        let Some(job) = self.pdf_job.as_mut() else {
            return PdfPreviewSnapshot::Loading { page: 1 };
        };
        let snapshot = job.snapshot();
        match &snapshot {
            PdfPreviewSnapshot::Ready { snapshot } => {
                self.pdf_page_count = Some(snapshot.page_count)
            }
            PdfPreviewSnapshot::Fallback {
                page_count: Some(count),
                ..
            } => self.pdf_page_count = Some(*count),
            _ => {}
        }
        snapshot
    }

    pub(crate) fn pdf_preview_pending(&mut self) -> bool {
        self.pdf_job
            .as_mut()
            .is_some_and(|job| matches!(job.snapshot(), PdfPreviewSnapshot::Loading { .. }))
    }

    /// Request a PDF page without blocking the viewer or its command gateway.
    pub fn navigate_pdf(&mut self, action: PdfPageAction) {
        let current = self.pdf_job.as_ref().map_or(1, PdfJob::page);
        let page = match action {
            PdfPageAction::Goto { page } => page,
            PdfPageAction::Next => {
                if self.pdf_page_count.is_some_and(|count| current >= count) {
                    return;
                }
                current.saturating_add(1)
            }
            PdfPageAction::Previous => current.saturating_sub(1).max(1),
        };
        if !matches!(action, PdfPageAction::Goto { .. })
            && self.pdf_job.is_some()
            && page == current
        {
            return;
        }
        self.pdf_job = None;
        self.pdf_job = Some(PdfJob::start(
            self.pdf_source(),
            Arc::clone(&self.pdf_port),
            page,
        ));
    }

    fn pdf_source(&self) -> PdfSource {
        PdfSource {
            provider: Arc::clone(&self.vfs),
            path: self.path.clone(),
            file_size: self.file_size,
            chunk_size: self.chunk_size,
        }
    }

    #[cfg(test)]
    pub(super) fn set_pdf_preview_port(&mut self, port: Arc<dyn PdfPreviewPort>) {
        self.pdf_port = port;
    }

    /// Get a bounded window over logical CSV or TSV records and columns.
    pub fn query_table_window(
        &mut self,
        row_offset: u64,
        row_len: u32,
        column_offset: u32,
        column_len: u32,
    ) -> Result<DocumentPreview<TableWindow>> {
        let mut table = match self.table.take() {
            Some(table) => table,
            None => match TablePreview::open(self, self.extension == "tsv")? {
                DocumentPreview::Ready(table) => table,
                DocumentPreview::RawText(reason) => return Ok(DocumentPreview::RawText(reason)),
            },
        };
        let result = table.window(self, row_offset, row_len, column_offset, column_len);
        if matches!(result, Ok(DocumentPreview::Ready(_))) {
            self.table = Some(table);
        }
        result
    }

    /// Switch display mode. `Auto` re-runs detection.
    pub fn set_mode(&mut self, mode: ViewerMode) -> Result<()> {
        self.clear_search();
        self.pdf_job = None;
        self.mode = self.resolve_mode(mode)?;
        if matches!(self.mode, ResolvedMode::Text) && self.encoding.is_none() {
            self.detect_bom_and_encoding()?;
        }
        Ok(())
    }

    pub fn query_text_window(&mut self, offset: u64, len: u32) -> Result<TextWindow> {
        Ok(self.query_text_snapshot(offset, len)?.window)
    }

    pub(crate) fn query_text_snapshot(&mut self, offset: u64, len: u32) -> Result<TextSnapshot> {
        if self.encoding.is_none() {
            self.detect_bom_and_encoding()?;
        }
        let search = self.search_state();
        let regex = self
            .search
            .as_ref()
            .and_then(SearchController::regex)
            .cloned();
        let active = search
            .as_ref()
            .and_then(|state| state.active_match.as_ref());
        let mut window =
            text::query_window(self, offset, len, regex.as_ref().map(|r| (r, active)))?;
        window.spans = syntax::spans_for_window(self.language, &window.lines);
        if let Some(state) = search.as_ref().filter(|state| !state.criteria.regex) {
            window.match_spans = text::match_spans_for_window(
                &window.lines,
                &state.criteria,
                state.active_match.as_ref(),
            );
        }
        let navigation = self.navigation_state_from_search(search.as_ref());
        Ok(TextSnapshot {
            window,
            search,
            navigation,
        })
    }

    /// Start a fresh forward search from a zero-based line (or file start).
    pub fn start_search(
        &mut self,
        criteria: SearchCriteria,
        anchor_line: Option<u64>,
    ) -> Result<()> {
        self.ensure_text_searchable()?;
        self.replace_search(SearchRequest {
            criteria,
            direction: SearchDirection::Forward,
            anchor: SearchAnchor::Line(anchor_line.unwrap_or(0)),
            wrap: false,
            content_start: self.content_start,
        })
    }

    /// Search for the next overlapping occurrence, optionally wrapping once.
    pub fn search_next(&mut self, wrap: bool) -> Result<()> {
        self.ensure_text_searchable()?;
        let current = self
            .search_state()
            .ok_or(CoreError::NoViewerSearchCriteria)?;
        let anchor = current
            .active_match
            .as_ref()
            .map_or(SearchAnchor::Byte(0), |found| {
                SearchAnchor::Byte(if current.criteria.regex {
                    found.byte_end
                } else {
                    found.byte_start.saturating_add(1)
                })
            });
        self.replace_search(SearchRequest {
            criteria: current.criteria,
            direction: SearchDirection::Forward,
            anchor,
            wrap,
            content_start: self.content_start,
        })
    }

    /// Search for the previous overlapping occurrence, optionally wrapping once.
    pub fn search_previous(&mut self, wrap: bool) -> Result<()> {
        self.ensure_text_searchable()?;
        let current = self
            .search_state()
            .ok_or(CoreError::NoViewerSearchCriteria)?;
        let anchor = current
            .active_match
            .as_ref()
            .map_or(SearchAnchor::Byte(self.file_size), |found| {
                SearchAnchor::Byte(found.byte_start)
            });
        self.replace_search(SearchRequest {
            criteria: current.criteria,
            direction: SearchDirection::Backward,
            anchor,
            wrap,
            content_start: self.content_start,
        })
    }

    /// Cancel and discard the current search generation.
    pub fn clear_search(&mut self) {
        if let Some(controller) = self.search.take() {
            controller.cancel();
        }
    }

    /// Clone the current bounded search state for a query caller.
    pub fn search_state(&self) -> Option<SearchState> {
        self.search.as_ref().map(|controller| {
            let mut state = controller.snapshot();
            if let Some(found) = state.active_match.as_mut() {
                // Only the literal scanner counts the BOM in its first-line column.
                if found.line == 0 && !state.criteria.regex {
                    found.byte_column = found.byte_column.saturating_sub(self.content_start);
                }
            }
            state
        })
    }

    /// Last visible search or goto-line target, whichever has the newer revision.
    pub fn navigation_state(&self) -> Option<NavigationState> {
        self.state_snapshot().1
    }

    /// Capture search and navigation from one search-controller snapshot.
    pub(crate) fn state_snapshot(&self) -> (Option<SearchState>, Option<NavigationState>) {
        let search = self.search_state();
        let navigation = self.navigation_state_from_search(search.as_ref());
        (search, navigation)
    }

    fn navigation_state_from_search(
        &self,
        search: Option<&SearchState>,
    ) -> Option<NavigationState> {
        let search = search.and_then(|state| state.navigation);
        match (self.navigation, search) {
            (Some(goto), Some(found)) => Some(if found.revision > goto.revision {
                found
            } else {
                goto
            }),
            (Some(goto), None) => Some(goto),
            (None, Some(found)) => Some(found),
            (None, None) => None,
        }
    }

    /// Resolve one-based `line` without clamping and publish its zero-based target.
    pub fn goto_line(&mut self, line: u64) -> Result<NavigationState> {
        self.ensure_text_searchable()?;
        if line == 0 {
            return Err(CoreError::ViewerLineOutOfRange {
                requested: line,
                total: text::indexed_real_lines(self),
            });
        }
        text::ensure_line_index(self, line)?;
        let total = text::indexed_real_lines(self);
        if line > total {
            return Err(CoreError::ViewerLineOutOfRange {
                requested: line,
                total,
            });
        }
        let navigation = NavigationState {
            revision: self.take_navigation_revision(),
            target_line: line - 1,
        };
        self.navigation = Some(navigation);
        Ok(navigation)
    }

    pub fn query_hex_window(&mut self, offset: u64, len: u32) -> Result<HexWindow> {
        hex::query_window(self, offset, len)
    }

    pub fn image_info(&mut self) -> Result<Option<ImageInfo>> {
        if let Some(cached) = &self.image_cache {
            return Ok(cached.clone());
        }
        let info = image::sniff(self)?;
        self.image_cache = Some(info.clone());
        Ok(info)
    }

    // --- internals used by submodules ---------------------------------------

    pub(super) fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    pub(super) fn preview_max(&self) -> u64 {
        self.preview_max
    }

    /// Byte offset of the first content byte (0, or 3 after a UTF-8 BOM).
    pub(crate) fn content_start(&self) -> u64 {
        self.content_start
    }

    /// At most `max` bytes of the text from its first content byte (after a
    /// UTF-8 BOM), read in `chunk_size` reads through this session's own
    /// handle — the bounded read behind the find result preview.
    pub(crate) fn read_text_prefix(&self, max: u64) -> Result<Vec<u8>> {
        let mut handle = self.open_handle()?;
        self.skip_bytes(&mut handle, self.content_start)?;
        self.read_prefix(&mut handle, usize::try_from(max).unwrap_or(usize::MAX))
    }

    pub(super) fn line_index(&self) -> &[u64] {
        &self.line_index
    }

    pub(super) fn line_index_mut(&mut self) -> &mut Vec<u64> {
        &mut self.line_index
    }

    pub(super) fn line_index_complete(&self) -> bool {
        self.line_index_complete
    }

    pub(super) fn set_line_index_complete(&mut self, complete: bool) {
        self.line_index_complete = complete;
    }

    pub(super) fn set_encoding(&mut self, encoding: DetectedEncoding) {
        self.encoding = Some(encoding);
    }

    pub(super) fn open_handle(&self) -> Result<quickthorn_vfs::ReadHandle> {
        Ok(self.vfs.read(&self.path)?)
    }

    /// Skip `bytes` from the start of `handle` using only `chunk_size` buffers.
    pub(super) fn skip_bytes(
        &self,
        handle: &mut quickthorn_vfs::ReadHandle,
        bytes: u64,
    ) -> Result<()> {
        let mut remaining = bytes;
        let mut buf = vec![0u8; self.chunk_size];
        while remaining > 0 {
            let want = (buf.len() as u64).min(remaining) as usize;
            let n = handle.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;
        }
        Ok(())
    }

    /// Read up to `want` bytes into a fresh Vec using bounded chunk reads.
    pub(super) fn read_prefix(
        &self,
        handle: &mut quickthorn_vfs::ReadHandle,
        want: usize,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(want.min(self.chunk_size));
        let mut buf = vec![0u8; self.chunk_size];
        while out.len() < want {
            let need = (want - out.len()).min(buf.len());
            let n = handle.read(&mut buf[..need])?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        Ok(out)
    }

    fn resolve_mode(&mut self, mode: ViewerMode) -> Result<ResolvedMode> {
        match mode {
            ViewerMode::Text => Ok(ResolvedMode::Text),
            ViewerMode::Hex => Ok(ResolvedMode::Hex),
            ViewerMode::Image => Ok(ResolvedMode::Image),
            ViewerMode::Auto => {
                if image::has_image_magic(self)? {
                    Ok(ResolvedMode::Image)
                } else if self.looks_binary()? {
                    Ok(ResolvedMode::Hex)
                } else {
                    Ok(ResolvedMode::Text)
                }
            }
        }
    }

    fn ensure_text_searchable(&self) -> Result<()> {
        if matches!(self.mode, ResolvedMode::Text) {
            Ok(())
        } else {
            Err(CoreError::UnsupportedViewerSearchMode {
                mode: match self.mode {
                    ResolvedMode::Text => "text",
                    ResolvedMode::Hex => "hex",
                    ResolvedMode::Image => "image",
                },
            })
        }
    }

    fn replace_search(&mut self, request: SearchRequest) -> Result<()> {
        let revision = self.next_navigation_revision.saturating_add(1);
        let replacement = SearchController::spawn(
            Arc::clone(&self.vfs),
            self.path.clone(),
            self.file_size,
            self.chunk_size,
            revision,
            request,
        )?;
        self.next_navigation_revision = revision;
        self.clear_search();
        self.search = Some(replacement);
        Ok(())
    }

    fn take_navigation_revision(&mut self) -> u64 {
        self.next_navigation_revision = self.next_navigation_revision.saturating_add(1);
        self.next_navigation_revision
    }

    fn looks_binary(&self) -> Result<bool> {
        let mut handle = self.open_handle()?;
        let sample = self.read_prefix(&mut handle, self.chunk_size.min(4096))?;
        if sample.is_empty() {
            return Ok(false);
        }
        Ok(sample_looks_binary(&sample))
    }

    fn detect_bom_and_encoding(&mut self) -> Result<()> {
        let mut handle = self.open_handle()?;
        let sample = self.read_prefix(&mut handle, self.chunk_size.min(64 * 1024))?;
        let (start, body) = if sample.starts_with(&[0xEF, 0xBB, 0xBF]) {
            (3u64, &sample[3..])
        } else {
            (0u64, sample.as_slice())
        };
        self.content_start = start;
        self.line_index.clear();
        self.line_index.push(start);
        self.line_index_complete = self.file_size <= start;
        if self.language.is_none() {
            if let Some(first_line) = body
                .split(|&b| b == b'\n')
                .next()
                .and_then(|line| std::str::from_utf8(line).ok())
            {
                self.language = syntax::detect_shebang(first_line.trim_end_matches('\r'));
            }
        }
        if std::str::from_utf8(body).is_ok() {
            self.encoding = Some(DetectedEncoding::Utf8);
        } else {
            self.encoding = Some(DetectedEncoding::Utf8Lossy);
        }
        Ok(())
    }
}

/// Auto-mode binary sniff over the leading sample.
///
/// Any NUL byte means binary (text in the encodings the viewer decodes never
/// contains one). Otherwise a sample where at least one byte in ten is a C0
/// control other than tab, LF, FF, CR or ESC (ANSI colour) — or DEL — is
/// treated as binary too.
fn sample_looks_binary(sample: &[u8]) -> bool {
    if sample.contains(&0) {
        return true;
    }
    let controls = sample
        .iter()
        .filter(|&&b| (b < 0x20 && !matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | 0x1B)) || b == 0x7F)
        .count();
    controls * 10 >= sample.len()
}

/// Map a lowered, dot-free extension onto a stable document-kind identifier
/// from the curated system-document list, or `None` outside it. Detection is
/// extension-only (the same string [`ViewerSession::open`] already computed
/// for syntax) — it reads no additional file content and never feeds
/// [`ViewerSession::resolve_mode`].
fn document_kind_for_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "pdf" => Some("pdf"),
        "doc" | "docx" => Some("word"),
        "xls" | "xlsx" => Some("excel"),
        "ppt" | "pptx" => Some("powerpoint"),
        "odt" | "ods" | "odp" => Some("opendocument"),
        "epub" => Some("epub"),
        _ => None,
    }
}
