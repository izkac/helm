use quickthorn_api::{
    CmdlineCompletionCandidate, CmdlineCompletionWindow, PaneSide,
    MAX_CMDLINE_COMPLETION_CANDIDATES,
};

use crate::{Result, Workspace};

use super::{classify, quote};

impl Workspace {
    pub(crate) fn cmdline_complete(
        &self,
        pane: PaneSide,
        line: &str,
        caret: u32,
    ) -> Result<CmdlineCompletionWindow> {
        let file = self.column(pane).active().file()?;
        let grammar = self.cmdline.grammar();
        let mut caret = (caret as usize).min(line.len());
        while !line.is_char_boundary(caret) {
            caret -= 1;
        }
        let (range, prefix, argument) = classify::completion_word(line, caret, grammar);
        let max = MAX_CMDLINE_COMPLETION_CANDIDATES;
        let candidates = if argument {
            let prefix: Vec<_> = prefix.chars().flat_map(char::to_lowercase).collect();
            file.session()
                .collect_visible_names(max, |name, is_directory| {
                    let matches = name
                        .chars()
                        .flat_map(char::to_lowercase)
                        .take(prefix.len())
                        .eq(prefix.iter().copied());
                    if !matches {
                        return None;
                    }
                    Some(CmdlineCompletionCandidate {
                        text: quote::quote_literal(grammar, name).ok()?,
                        label: name.to_owned(),
                        is_directory,
                    })
                })
        } else {
            let cwd = file.path().display().into();
            self.cmdline
                .history
                .query(&cwd, Some(&prefix), max as u32)
                .entries
                .into_iter()
                .map(|entry| CmdlineCompletionCandidate {
                    text: entry.line.clone(),
                    label: entry.line,
                    is_directory: false,
                })
                .collect()
        };
        Ok(CmdlineCompletionWindow {
            replace_start: range.start as u32,
            replace_end: range.end as u32,
            candidates,
        })
    }
}
