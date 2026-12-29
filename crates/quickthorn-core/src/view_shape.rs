//! One conversion between a view index and a content index.
//!
//! `WindowResult::total` counts content rows only. When the directory has a
//! parent entry, view index 0 is that entry and every content index is one
//! higher. Callers that receive a wire index go through this type.

/// Whether the active directory view leads with the parent entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewShape {
    pub has_parent: bool,
}

impl ViewShape {
    /// Content rows plus the parent entry when this view has one.
    pub fn view_len(self, content_total: u64) -> u64 {
        content_total + u64::from(self.has_parent)
    }

    /// Content index for `view`, or `None` when `view` is the parent slot.
    pub fn to_content(self, view: u64) -> Option<u64> {
        if self.has_parent {
            view.checked_sub(1)
        } else {
            Some(view)
        }
    }

    /// View index of a content row.
    pub fn to_view(self, content: u64) -> u64 {
        if self.has_parent {
            content.saturating_add(1)
        } else {
            content
        }
    }

    /// `view` addresses a row of this view, parent slot included.
    pub fn in_view(self, view: u64, content_total: u64) -> bool {
        view < self.view_len(content_total)
    }

    /// Content index for an in-range view index.
    ///
    /// `None` when `view` is the parent slot or past the view.
    pub fn content_at(self, view: u64, content_total: u64) -> Option<u64> {
        if !self.in_view(view, content_total) {
            return None;
        }
        self.to_content(view)
    }

    /// `(content offset, content len, this page leads with the parent entry)`.
    ///
    /// A zero `len` requests no rows. Offset 0 of a parent view spends the
    /// first returned slot on the parent entry.
    pub fn content_window(self, offset: u64, len: u32) -> (u64, u32, bool) {
        if !self.has_parent || len == 0 {
            return (offset, len, false);
        }
        if offset == 0 {
            (0, len.saturating_sub(1), true)
        } else {
            (offset.saturating_sub(1), len, false)
        }
    }
}
