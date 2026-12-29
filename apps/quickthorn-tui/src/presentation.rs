//! Bounded terminal text. Ratatui performs the grapheme/cell clipping.
use ratatui::{buffer::Buffer, layout::Rect, style::Style, text::Line};

pub(crate) fn width(text: &str) -> usize {
    Line::from(text).width()
}

pub(crate) fn escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn prefix(text: &str, cells: usize) -> String {
    let cells = u16::try_from(cells).unwrap_or(u16::MAX);
    if cells == 0 {
        return String::new();
    }
    let mut buffer = Buffer::empty(Rect::new(0, 0, cells, 1));
    let (end, _) = buffer.set_stringn(0, 0, text, usize::from(cells), Style::default());
    let mut out = String::new();
    let mut x = 0;
    while x < end {
        let symbol = buffer[(x, 0)].symbol();
        out.push_str(symbol);
        x += u16::try_from(width(symbol).max(1)).unwrap_or(1);
    }
    out
}

pub(crate) fn wrap(text: &str, cells: usize) -> Vec<String> {
    if cells == 0 {
        return Vec::new();
    }
    let text = escape(text);
    let source = Line::from(text.as_str());
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for grapheme in source.styled_graphemes(Style::default()) {
        let grapheme_width = width(grapheme.symbol);
        if !line.is_empty() && used + grapheme_width > cells {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        // Preserve source graphemes, including standalone zero-width ones.
        // Buffer output bytes are not an index into the source string.
        line.push_str(grapheme.symbol);
        used += grapheme_width;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

pub(crate) fn clip(text: &str, cells: usize, suffix: &str) -> String {
    let text = escape(text);
    if width(&text) <= cells {
        return text;
    }
    let suffix = escape(suffix);
    let suffix = prefix(&suffix, cells.saturating_sub(3));
    if cells < 3 {
        return prefix(&text, cells);
    }
    format!("{}...{suffix}", prefix(&text, cells - 3 - width(&suffix)))
}

/// Inspect by display cells, never starting inside a combining or wide grapheme.
pub(crate) fn pan(text: &str, cells: usize) -> String {
    let text = escape(text);
    let line = Line::from(text.as_str());
    let mut skipped = 0;
    line.styled_graphemes(Style::default())
        .filter_map(|grapheme| {
            if skipped < cells {
                skipped += width(grapheme.symbol);
                None
            } else {
                Some(grapheme.symbol)
            }
        })
        .collect()
}

pub(crate) fn padded(text: &str, cells: usize, right: bool) -> String {
    let text = clip(text, cells, "");
    let padding = " ".repeat(cells.saturating_sub(width(&text)));
    if right {
        format!("{padding}{text}")
    } else {
        format!("{text}{padding}")
    }
}

pub(crate) struct Columns {
    pub name: usize,
    pub extended: bool,
    pub size: bool,
    pub size_width: usize,
    pub usage_bar: bool,
    pub git_width: usize,
    pub vcs_label: &'static str,
    pub git_position: quickthorn_api::VcsBadgePosition,
    /// Column-set cell (Dimensions / Attr); 0 when the set adds none.
    pub extra_width: usize,
    pub extra_label: &'static str,
}

impl Columns {
    pub fn for_usage(cells: u16, usage_active: bool) -> Self {
        let extended = cells >= 56;
        let size = cells >= 40;
        let usage_bar = usage_active && cells >= 72;
        let size_width = if usage_bar { 20 } else { 9 };
        let extra_size = size_width - 9;
        Self {
            name: usize::from(cells).saturating_sub(
                3 + if extended {
                    29 + extra_size
                } else if size {
                    10 + extra_size
                } else {
                    0
                },
            ),
            extended,
            size,
            size_width,
            usage_bar,
            git_width: 0,
            vcs_label: "Git",
            git_position: quickthorn_api::VcsBadgePosition::Right,
            extra_width: 0,
            extra_label: "",
        }
    }

    /// Room for one column-set cell, taken from Name like the VCS badge.
    pub fn with_extra(mut self, label: &'static str) -> Self {
        if self.name >= 24 {
            self.extra_width = 11;
            self.extra_label = label;
            self.name -= self.extra_width + 1;
        }
        self
    }

    pub fn with_git(mut self, position: quickthorn_api::VcsBadgePosition) -> Self {
        // Keep enough room for names when metadata columns are present.
        if self.name >= 24 {
            self.git_width = 5;
            self.git_position = position;
            self.name -= self.git_width + 1;
        }
        self
    }

    pub fn header(&self) -> String {
        let mut text = String::from("   ");
        if self.git_width > 0 && self.git_position == quickthorn_api::VcsBadgePosition::Left {
            text.push_str(&format!(
                "{} ",
                padded(self.vcs_label, self.git_width, false)
            ));
        }
        text.push_str(&padded("Name", self.name, false));
        if self.extended {
            text.push_str(&format!(" {}", padded("Ext", 7, false)));
        }
        if self.size {
            text.push_str(&format!(" {}", padded("Size", self.size_width, true)));
        }
        if self.extended {
            text.push_str(" Modified  ");
        }
        if self.extra_width > 0 {
            text.push_str(&format!(
                " {}",
                padded(self.extra_label, self.extra_width, false)
            ));
        }
        if self.git_width > 0 && self.git_position == quickthorn_api::VcsBadgePosition::Right {
            text.push_str(&format!(
                " {}",
                padded(self.vcs_label, self.git_width, false)
            ));
        }
        text
    }
}

pub(crate) fn modified(seconds: Option<i64>) -> String {
    let Some(seconds) = seconds else {
        return "-".into();
    };
    // Gregorian civil date from Unix days, including pre-epoch timestamps.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day = days - era * 146_097;
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let doy = day - (365 * year + year / 4 - year / 100);
    let month = (5 * doy + 2) / 153;
    let date = doy - (153 * month + 2) / 5 + 1;
    let month = month + if month < 10 { 3 } else { -9 };
    let year = year + era * 400 + i64::from(month <= 2);
    if !(0..=9999).contains(&year) {
        return "-".into();
    }
    format!("{year:04}-{month:02}-{date:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_details_wrap_preserves_zero_width_graphemes_without_utf8_slicing() {
        for text in ["a\u{200b}b", "\u{200b}a", "a\u{200b}", "\u{200b}"] {
            let lines = wrap(text, 2);
            assert_eq!(lines.concat(), text, "full source must survive: {text:?}");
            assert!(lines.iter().all(|line| width(line) <= 2));
        }
    }

    #[test]
    fn pane_details_wrap_keeps_cjk_combining_emoji_and_escaped_controls() {
        for text in [
            "甲乙.txt",
            "cafe\u{301}.txt",
            "👩‍💻-name.txt",
            "long\tname\n.txt",
        ] {
            for cells in [2, 3, 8] {
                let lines = wrap(text, cells);
                assert_eq!(lines.concat(), escape(text));
                assert!(
                    lines.iter().all(|line| width(line) <= cells),
                    "{text:?} at {cells}: {lines:?}"
                );
            }
        }
    }
}
