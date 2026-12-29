use crate::{CoreError, Result};
use quickthorn_api::TransferFilter;

/// Interpret the dialog and CLI filter syntax without contacting a provider.
pub(crate) fn parse(text: &str, match_case: bool) -> Result<TransferFilter> {
    let mut filter = TransferFilter {
        match_case,
        ..TransferFilter::default()
    };
    let mut excluding = false;
    let mut quoted = false;
    let mut start = None;
    for (offset, ch) in text.char_indices() {
        if matches!(ch, '\r' | '\n') {
            return Err(syntax(format!("unexpected line break at byte {offset}")));
        }
        if ch == '"' {
            start.get_or_insert(offset);
            quoted = !quoted;
        } else if !quoted && (ch == '|' || ch == ';' || ch.is_whitespace()) {
            if let Some(start) = start.take() {
                push(&mut filter, &text[start..offset], excluding)?;
            }
            if ch == '|' {
                if excluding {
                    return Err(syntax(format!("extra `|` at byte {offset}")));
                }
                excluding = true;
            }
        } else {
            start.get_or_insert(offset);
        }
    }
    if let Some(start) = start {
        let item = &text[start..];
        if quoted {
            let excerpt: String = item.chars().take(40).collect();
            return Err(syntax(format!(
                "unclosed quote in item {excerpt:?} at byte {start}"
            )));
        }
        push(&mut filter, item, excluding)?;
    }
    Ok(filter)
}

fn push(filter: &mut TransferFilter, raw: &str, excluding: bool) -> Result<()> {
    let pattern = raw.trim_end_matches('"');
    let folder = excluding && pattern.ends_with(['/', '\\']);
    let pattern = if folder {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    let (field, patterns) = if folder {
        ("exclude_folders", &mut filter.exclude_folders)
    } else if excluding {
        ("exclude_files", &mut filter.exclude_files)
    } else {
        ("include", &mut filter.include)
    };
    // At most this many characters are needed to prove that the byte cap
    // was exceeded. A malformed item cannot grow the typed result.
    let pattern: String = pattern
        .chars()
        .filter(|&ch| ch != '"')
        .take(quickthorn_api::FIND_EXCLUDE_PATTERN_MAX_BYTES + 1)
        .collect();
    quickthorn_ops::TransferFilter::validate_pattern(field, patterns.len(), &pattern)
        .map_err(crate::dispatch::from_ops)?;
    patterns.push(pattern);
    Ok(())
}

fn syntax(message: String) -> CoreError {
    CoreError::InvalidArguments {
        id: "ParseTransferFilter".into(),
        message,
    }
}
