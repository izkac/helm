//! Bounded document presentations for both viewer surfaces.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MarkdownPreview {
    pub blocks: Vec<MarkdownNode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MarkdownNode {
    #[serde(flatten)]
    pub kind: MarkdownKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<MarkdownNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MarkdownAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MarkdownKind {
    Heading {
        level: u8,
    },
    Paragraph,
    BlockQuote,
    List {
        start: Option<u64>,
    },
    ListItem,
    CodeBlock {
        language: Option<String>,
    },
    Table {
        alignments: Vec<MarkdownAlignment>,
    },
    TableHead,
    TableRow,
    TableCell,
    Emphasis,
    Strong,
    Strikethrough,
    /// URL for inspection or explicit action by the frontend.
    Link {
        url: Option<String>,
    },
    Text {
        text: String,
    },
    Code {
        text: String,
    },
    Break,
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TableWindow {
    pub delimiter: char,
    pub row_offset: u64,
    pub column_offset: u32,
    pub header: Option<Vec<String>>,
    pub rows: Vec<Vec<String>>,
    pub total_columns: u32,
    /// Lower bound until the input has been exhausted.
    pub indexed_rows: u64,
    pub exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "kebab-case")]
pub enum DocumentPreview<T> {
    Ready(T),
    RawText(PreviewFallback),
}

impl<T> DocumentPreview<T> {
    pub fn map<U>(self, convert: impl FnOnce(T) -> U) -> DocumentPreview<U> {
        match self {
            Self::Ready(value) => DocumentPreview::Ready(convert(value)),
            Self::RawText(reason) => DocumentPreview::RawText(reason),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewFallback {
    MarkdownTooLarge,
    MarkdownInvalidUtf8,
    MarkdownTooComplex,
    TableRecordLimit,
    KeyValueTooLarge,
    KeyValueInvalidUtf8,
    KeyValueTooComplex,
    FormattedTooLarge,
    FormattedInvalidUtf8,
    FormattedTooComplex,
    FormattedInvalidSyntax,
}

impl std::fmt::Display for PreviewFallback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MarkdownTooLarge => "markdown-too-large",
            Self::MarkdownInvalidUtf8 => "markdown-invalid-utf8",
            Self::MarkdownTooComplex => "markdown-too-complex",
            Self::TableRecordLimit => "table-record-limit",
            Self::KeyValueTooLarge => "key-value-too-large",
            Self::KeyValueInvalidUtf8 => "key-value-invalid-utf8",
            Self::KeyValueTooComplex => "key-value-too-complex",
            Self::FormattedTooLarge => "formatted-too-large",
            Self::FormattedInvalidUtf8 => "formatted-invalid-utf8",
            Self::FormattedTooComplex => "formatted-too-complex",
            Self::FormattedInvalidSyntax => "formatted-invalid-syntax",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KeyValueFormat {
    Dotenv,
    Ini,
    Properties,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum KeyValueKind {
    Empty,
    Boolean,
    Number,
    Url,
    Quoted,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum KeyValueItem {
    Comment {
        text: String,
    },
    Entry {
        line: u64,
        key: String,
        value: String,
        value_kind: KeyValueKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeyValueSection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub items: Vec<KeyValueItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct KeyValuePreview {
    pub format: KeyValueFormat,
    pub sections: Vec<KeyValueSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FormattedTextPreview {
    pub language: String,
    pub lines: Vec<String>,
    pub spans: Vec<crate::ViewSyntaxSpan>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ViewerDocumentKind {
    Markdown,
    Pdf,
    KeyValue,
    FormattedText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "preview", rename_all = "kebab-case")]
pub enum ViewerDocumentPreview {
    Markdown(DocumentPreview<MarkdownPreview>),
    Pdf(PdfPreviewSnapshot),
    KeyValue(DocumentPreview<KeyValuePreview>),
    FormattedText(DocumentPreview<FormattedTextPreview>),
}

/// A single bounded page raster. Page indices start at one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PdfPageSnapshot {
    pub page: u32,
    pub page_count: u32,
    pub width: u16,
    pub height: u16,
    pub png_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum PdfPreviewSnapshot {
    Loading {
        page: u32,
    },
    Ready {
        snapshot: PdfPageSnapshot,
    },
    Fallback {
        page: u32,
        reason: PdfPreviewFallback,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page_count: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PdfPreviewFallback {
    Corrupt,
    Encrypted,
    Unsupported,
    InputLimit,
    RenderLimit,
    PageOutOfRange,
    ReadFailed,
    IsolationUnavailable,
    RendererFailed,
    TimedOut,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum PdfPageAction {
    Next,
    Previous,
    Goto { page: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ViewPdfPageArgs {
    #[serde(default)]
    pub target: crate::ViewTarget,
    #[serde(flatten)]
    pub action: PdfPageAction,
}
