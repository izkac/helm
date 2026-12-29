//! Bounded CommonMark input, represented entirely as data.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag};

use crate::error::Result;

use super::{
    DocumentPreview, MarkdownAlignment, MarkdownKind, MarkdownNode, MarkdownPreview,
    PreviewFallback, ViewerSession,
};

pub(super) const MAX_MARKDOWN_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MARKDOWN_EVENTS: usize = 32 * 1024;
const MAX_MARKDOWN_DEPTH: usize = 48;

pub(super) fn preview(session: &ViewerSession) -> Result<DocumentPreview<MarkdownPreview>> {
    if session.file_size() > MAX_MARKDOWN_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::MarkdownTooLarge));
    }
    let bytes = session.read_text_prefix(MAX_MARKDOWN_BYTES + 1)?;
    if bytes.len() as u64 > MAX_MARKDOWN_BYTES {
        return Ok(DocumentPreview::RawText(PreviewFallback::MarkdownTooLarge));
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::MarkdownInvalidUtf8,
        ));
    };
    // Refuse documents with excessive block counts before allocating a parser.
    if text
        .bytes()
        .filter(|&byte| byte == b'\n')
        .take(MAX_MARKDOWN_EVENTS + 1)
        .count()
        > MAX_MARKDOWN_EVENTS
    {
        return Ok(DocumentPreview::RawText(
            PreviewFallback::MarkdownTooComplex,
        ));
    }
    Ok(match parse(text) {
        Some(preview) => DocumentPreview::Ready(preview),
        None => DocumentPreview::RawText(PreviewFallback::MarkdownTooComplex),
    })
}

#[derive(Default)]
struct Frame {
    kind: Option<MarkdownKind>,
    children: Vec<MarkdownNode>,
}

fn parse(text: &str) -> Option<MarkdownPreview> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut frames = vec![Frame::default()];
    for (index, event) in Parser::new_ext(text, options).enumerate() {
        if index >= MAX_MARKDOWN_EVENTS {
            return None;
        }
        let kind = match event {
            Event::Start(tag) => {
                if frames.len() >= MAX_MARKDOWN_DEPTH {
                    return None;
                }
                frames.push(Frame {
                    kind: container(tag),
                    children: Vec::new(),
                });
                continue;
            }
            Event::End(_) => {
                let child = frames.pop()?;
                let parent = frames.last_mut()?;
                if let Some(kind) = child.kind {
                    parent.children.push(MarkdownNode {
                        kind,
                        children: child.children,
                    });
                } else {
                    parent.children.extend(child.children);
                }
                continue;
            }
            Event::Text(text) => MarkdownKind::Text {
                text: text.into_string(),
            },
            Event::Code(text) => MarkdownKind::Code {
                text: text.into_string(),
            },
            Event::SoftBreak | Event::HardBreak => MarkdownKind::Break,
            Event::Rule => MarkdownKind::Rule,
            // Raw HTML is discarded. Image containers contribute only alt text.
            _ => continue,
        };
        frames.last_mut()?.children.push(MarkdownNode {
            kind,
            children: Vec::new(),
        });
    }
    Some(MarkdownPreview {
        blocks: frames.pop()?.children,
    })
}

fn container(tag: Tag<'_>) -> Option<MarkdownKind> {
    Some(match tag {
        Tag::Heading { level, .. } => MarkdownKind::Heading { level: level as u8 },
        Tag::Paragraph => MarkdownKind::Paragraph,
        Tag::BlockQuote(_) => MarkdownKind::BlockQuote,
        Tag::List(start) => MarkdownKind::List { start },
        Tag::Item => MarkdownKind::ListItem,
        Tag::CodeBlock(block) => MarkdownKind::CodeBlock {
            language: match block {
                CodeBlockKind::Fenced(info) => info.split_whitespace().next().map(str::to_owned),
                CodeBlockKind::Indented => None,
            },
        },
        Tag::Table(columns) => MarkdownKind::Table {
            alignments: columns
                .into_iter()
                .map(|column| match column {
                    Alignment::None => MarkdownAlignment::None,
                    Alignment::Left => MarkdownAlignment::Left,
                    Alignment::Center => MarkdownAlignment::Center,
                    Alignment::Right => MarkdownAlignment::Right,
                })
                .collect(),
        },
        Tag::TableHead => MarkdownKind::TableHead,
        Tag::TableRow => MarkdownKind::TableRow,
        Tag::TableCell => MarkdownKind::TableCell,
        Tag::Emphasis => MarkdownKind::Emphasis,
        Tag::Strong => MarkdownKind::Strong,
        Tag::Strikethrough => MarkdownKind::Strikethrough,
        Tag::Link { dest_url, .. } => MarkdownKind::Link {
            url: safe_url(&dest_url),
        },
        _ => return None,
    })
}

fn safe_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let permitted = ["https", "http"]
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed));
    if permitted
        && !rest.is_empty()
        && !rest.starts_with('/')
        && !url.contains('\\')
        && !url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        Some(url.to_owned())
    } else {
        None
    }
}
