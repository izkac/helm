//! Revision-keyed whole-selection summaries.

use quickthorn_api::SelectionSummary;

use crate::error::{CoreError, Result};

use super::{TabId, Workspace};

impl Workspace {
    /// Bounded selected-count / hidden-count / known-bytes summary for `tab`.
    ///
    /// Repeats with an unchanged selection revision and listing generation
    /// reuse the cached aggregates instead of walking selected identities.
    pub fn selection_summary(&mut self, tab: TabId) -> Result<SelectionSummary> {
        // A fed tab's marks are find hits (UX-10), not the folder's.
        if let Some(summary) = self.fed_selection_summary(tab) {
            return Ok(summary);
        }
        let tab = self
            .find_tab_mut(tab)
            .ok_or(CoreError::UnknownTab(tab.get()))?;
        Ok(tab.file_mut()?.selection_summary())
    }

    /// Instrumented walk count for the summary path. Repeat queries that
    /// hit the revision-keyed cache do not increase this.
    pub fn selection_summary_scan_count(&self, tab: TabId) -> Result<u64> {
        let tab = self.find_tab(tab).ok_or(CoreError::UnknownTab(tab.get()))?;
        Ok(tab.file()?.selection_summary_scan_count())
    }
}
