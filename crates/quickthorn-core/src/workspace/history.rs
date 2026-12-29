//! Per-tab directory history (Task 5.5): back/forward stacks of `PaneRoute`.
//!
//! `docs/ARCHITECTURE.md`'s workspace-session spec: "Navigating pushes the
//! previous path onto back and clears forward; going back moves the current
//! path to forward." [`History`] holds the two stacks; it never opens a
//! session or resolves a path itself — [`super::tab::Tab::apply_navigation`]
//! is the only caller, and only after a new session has already opened
//! successfully (see that method's doc comment for why the ordering
//! matters).

use quickthorn_api::PaneRoute;

/// Which stack (if any) a navigation's previous path should land on.
///
/// Every `Tab` navigation funnels through one of these, so "what history
/// does to a navigation" is decided in exactly one place
/// ([`History::record`]) rather than re-implemented at each call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryMode {
    /// An ordinary navigation (enter/parent/root/swap/hotlist/open-in-other-
    /// pane/...): push the previous path onto `back`, clear `forward`.
    Push,
    /// A `nav.history_back` navigation: the previous path goes onto
    /// `forward` (so a subsequent `nav.history_forward` returns to it);
    /// `back`'s top entry — the one just navigated to — was already
    /// consumed by [`History::peek_back`]'s caller and is popped here.
    Back,
    /// A `nav.history_forward` navigation: the mirror image of `Back`.
    Forward,
    /// A refresh: re-opens the same path. Not a navigation as far as
    /// history is concerned — neither stack changes.
    Refresh,
}

/// Bound on each stack's length (`back` and `forward` independently).
///
/// 100 follows the same low-hundreds convention terminals and browsers use
/// for their own back/forward-ish history (e.g. a shell's default
/// `HISTSIZE`) — comfortably beyond any interactive back/forward workflow a
/// person would actually reach past, while keeping the memory attributable
/// to history fixed and trivial (100 `PaneRoute`s is a few KB at most)
/// regardless of how long a session runs. Without this bound, per-tab
/// history grows one entry per navigation forever — finding F76, the root
/// cause of the growth `soak nav-leak` measured (~6-7KB retained per
/// navigation including session-persist amplification): unbounded history
/// is a memory leak proportional to navigation count.
const HISTORY_CAP: usize = 100;

/// Drop the oldest (front) entries from `stack` until its length is at most
/// [`HISTORY_CAP`] — shared by [`History::record`]'s `Push` case (one
/// overflow entry at a time, the ordinary runtime path) and by
/// [`History::from_stacks`] (a restored session's stack may carry more than
/// the cap if it was written before this bound existed; the newest — most
/// recently visited — entries are kept, exactly what `record` would have
/// left behind had the cap always applied).
fn enforce_cap(stack: &mut Vec<PaneRoute>) {
    if stack.len() > HISTORY_CAP {
        let drop_count = stack.len() - HISTORY_CAP;
        stack.drain(0..drop_count);
    }
}

/// Per-tab back/forward directory history.
///
/// Starts empty for a freshly opened or duplicated tab: there is no
/// "previous path" until the tab has navigated at least once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    back: Vec<PaneRoute>,
    forward: Vec<PaneRoute>,
}

impl History {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Seed both stacks from a restored session snapshot (oldest-first,
    /// matching [`Self::back`] / [`Self::forward`] storage). Each stack is
    /// clamped to [`HISTORY_CAP`] on the way in — see [`enforce_cap`] — so a
    /// session file written before the cap existed cannot reintroduce
    /// unbounded history on restore.
    pub(super) fn from_stacks(mut back: Vec<PaneRoute>, mut forward: Vec<PaneRoute>) -> Self {
        enforce_cap(&mut back);
        enforce_cap(&mut forward);
        Self { back, forward }
    }

    /// The back stack, oldest first — `back.last()` is what `nav.history_back`
    /// would navigate to next.
    pub fn back(&self) -> &[PaneRoute] {
        &self.back
    }

    /// The forward stack, oldest first — `forward.last()` is what
    /// `nav.history_forward` would navigate to next.
    pub fn forward(&self) -> &[PaneRoute] {
        &self.forward
    }

    /// The path a `nav.history_back` navigation would target, without
    /// mutating anything. `None` means the back stack is empty — the
    /// caller's cue to no-op rather than attempt a navigation.
    pub(super) fn peek_back(&self) -> Option<&PaneRoute> {
        self.back.last()
    }

    /// The path a `nav.history_forward` navigation would target. See
    /// [`Self::peek_back`].
    pub(super) fn peek_forward(&self) -> Option<&PaneRoute> {
        self.forward.last()
    }

    /// Apply `mode`'s bookkeeping for a navigation away from `previous_path`
    /// that has ALREADY succeeded (a new session is already open) — this
    /// method only ever runs after that, so it never needs to undo itself.
    ///
    /// `Back`/`Forward` pop the stack `peek_back`/`peek_forward` already
    /// read from, rather than popping eagerly before the navigation was
    /// known to succeed — a failed navigation must leave history exactly as
    /// it was, same as it leaves the tab's path and session untouched.
    ///
    /// Every destination push enforces the bound: restored sessions can
    /// independently fill both stacks before the first Back or Forward.
    pub(super) fn record(&mut self, previous_path: PaneRoute, mode: HistoryMode) {
        match mode {
            HistoryMode::Push => {
                self.back.push(previous_path);
                self.forward.clear();
                enforce_cap(&mut self.back);
            }
            HistoryMode::Back => {
                self.back.pop();
                self.forward.push(previous_path);
                enforce_cap(&mut self.forward);
            }
            HistoryMode::Forward => {
                self.forward.pop();
                self.back.push(previous_path);
                enforce_cap(&mut self.back);
            }
            HistoryMode::Refresh => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp(s: &str) -> PaneRoute {
        PaneRoute::file(s)
    }

    /// workspace-session spec scenario "History is bounded": pushing more
    /// times than [`HISTORY_CAP`] must drop the oldest entries, leaving
    /// exactly the cap's most recent ones — expected paths derived from the
    /// same loop that drives the pushes, never hand-typed.
    #[test]
    fn push_beyond_cap_drops_oldest_and_keeps_exactly_the_most_recent_cap_entries() {
        let mut history = History::new();
        let total_pushes = HISTORY_CAP + 37;
        for i in 0..total_pushes {
            history.record(vp(&format!("/p{i}")), HistoryMode::Push);
        }
        assert_eq!(
            history.back().len(),
            HISTORY_CAP,
            "back stack must never exceed the cap, got {}",
            history.back().len()
        );
        let expected: Vec<PaneRoute> = ((total_pushes - HISTORY_CAP)..total_pushes)
            .map(|i| vp(&format!("/p{i}")))
            .collect();
        assert_eq!(
            history.back(),
            expected.as_slice(),
            "back stack must hold exactly the most recent cap entries, oldest dropped"
        );
    }

    /// A restored session's stack may carry more than the cap (an older
    /// session file written before this bound existed): [`History::from_
    /// stacks`] must clamp it down to the cap, keeping the MOST RECENT
    /// entries (the tail — `back`/`forward` are stored oldest-first).
    #[test]
    fn from_stacks_clamps_an_oversized_restored_stack_keeping_the_most_recent_entries() {
        let total = HISTORY_CAP + 42;
        let back: Vec<PaneRoute> = (0..total).map(|i| vp(&format!("/b{i}"))).collect();
        let forward: Vec<PaneRoute> = (0..total).map(|i| vp(&format!("/f{i}"))).collect();

        let history = History::from_stacks(back.clone(), forward.clone());

        assert_eq!(history.back().len(), HISTORY_CAP);
        assert_eq!(history.forward().len(), HISTORY_CAP);
        assert_eq!(
            history.back(),
            &back[total - HISTORY_CAP..],
            "restored back stack must keep the most recent (tail) entries"
        );
        assert_eq!(
            history.forward(),
            &forward[total - HISTORY_CAP..],
            "restored forward stack must keep the most recent (tail) entries"
        );
    }

    /// Anti-no-op pair: a restored stack already within the cap must pass
    /// through `from_stacks` untouched — proves the clamp above triggers
    /// only when actually oversized, not on every restore.
    #[test]
    fn from_stacks_leaves_an_in_bounds_stack_untouched() {
        let back = vec![vp("/a"), vp("/b")];
        let forward = vec![vp("/c")];
        let history = History::from_stacks(back.clone(), forward.clone());
        assert_eq!(history.back(), back.as_slice());
        assert_eq!(history.forward(), forward.as_slice());
    }

    #[test]
    fn a_fresh_history_has_empty_stacks() {
        let history = History::new();
        assert!(history.back().is_empty());
        assert!(history.forward().is_empty());
        assert_eq!(history.peek_back(), None);
        assert_eq!(history.peek_forward(), None);
    }

    /// workspace-session spec: "Navigating pushes the previous path onto
    /// back and clears forward."
    #[test]
    fn push_appends_to_back_and_clears_forward() {
        let mut history = History::new();
        history.record(vp("/a"), HistoryMode::Push);
        assert_eq!(history.back(), &[vp("/a")]);

        // Seed a forward entry the way `Back` would, then push again: the
        // forward stack must be cleared by the new ordinary navigation.
        history.record(vp("/b"), HistoryMode::Back);
        assert_eq!(history.forward(), &[vp("/b")]);

        history.record(vp("/c"), HistoryMode::Push);
        assert!(
            history.forward().is_empty(),
            "a fresh navigation must clear the forward stack"
        );
        assert_eq!(
            history.back(),
            &[vp("/c")],
            "the earlier `Back` already popped `/a` off the back stack"
        );
    }

    /// workspace-session spec scenario: `/a` → `/b` → back reports `/a`,
    /// with `/b` on the forward stack.
    #[test]
    fn back_moves_the_current_path_to_forward_and_pops_back() {
        let mut history = History::new();
        history.record(vp("/a"), HistoryMode::Push); // now at /b, back=[/a]
        assert_eq!(history.peek_back(), Some(&vp("/a")));

        // Simulate the actual "go back" transition: previous path (/b) is
        // recorded, target (/a) is what the caller already read via peek.
        history.record(vp("/b"), HistoryMode::Back);
        assert!(
            history.back().is_empty(),
            "back's top entry must be consumed"
        );
        assert_eq!(history.forward(), &[vp("/b")]);
    }

    /// workspace-session spec scenario: going back then navigating
    /// elsewhere leaves the forward stack empty.
    #[test]
    fn navigating_after_going_back_clears_forward_again() {
        let mut history = History::new();
        history.record(vp("/a"), HistoryMode::Push); // at /b
        history.record(vp("/b"), HistoryMode::Back); // at /a, forward=[/b]
        assert_eq!(history.forward(), &[vp("/b")]);

        history.record(vp("/a"), HistoryMode::Push); // navigate elsewhere from /a
        assert!(
            history.forward().is_empty(),
            "a navigation after going back must clear the forward stack, not \
             leave the stale entry from before"
        );
    }

    #[test]
    fn forward_moves_the_current_path_to_back_and_pops_forward() {
        let mut history = History::new();
        history.record(vp("/a"), HistoryMode::Push); // at /b, back=[/a]
        history.record(vp("/b"), HistoryMode::Back); // at /a, forward=[/b]

        history.record(vp("/a"), HistoryMode::Forward); // at /b again
        assert!(
            history.forward().is_empty(),
            "forward's top entry must be consumed"
        );
        assert_eq!(history.back(), &[vp("/a")]);
    }

    #[test]
    fn refresh_leaves_both_stacks_untouched() {
        let mut history = History::new();
        history.record(vp("/a"), HistoryMode::Push);
        let before = history.clone();

        history.record(vp("/b"), HistoryMode::Refresh);
        assert_eq!(history, before, "a refresh must not touch either stack");
    }
}
