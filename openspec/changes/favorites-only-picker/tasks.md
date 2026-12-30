## 1. Core outline

- [x] 1.1 Add the outline request and reply types to `crates/quickthorn-api/src/favorites.rs`, with the compatibility note in `lib.rs`, schema snapshots and generated desktop types. Verify with a snapshot review, a decode test for a request without the field, and a test that a reply without an outline keeps its previous bytes.
- [x] 1.2 Test, then implement, the empty-text Favorites outline in `workspace/folders.rs`. Verify with core tests for ungrouped-then-groups saved order, pairs in their saved place, empty groups omitted, folded headings with counts, and no recent, suggested, project or tab folder in the result.
- [x] 1.3 Test, then implement, the typed outline: favorites and pairs ranked together, the second section in the `all` order, the first highlight, and resolving results from both sections. Verify with one core test per scenario in the `folder-navigation` delta, plus duplicate targets and case-different targets.
- [x] 1.4 Test, then implement, paging over positions and single-section outlines for the other sources. Verify with 1,000 favorites in 40 groups: replies stay within 200 positions, pages join without gaps or repeats, section offsets match, an outdated revision is refused, and provider, metadata and connection call counters stay at zero.

## 2. Remembered folding

- [ ] 2.1 Test, then implement, the `<stem>-view.toml` store with a checked example, using the existing lock and atomic-replace helpers. Verify with tests for a missing, malformed, oversized and newer file, a failed write, dropping IDs of removed groups, keeping IDs when favorites failed to load, and two processes folding different groups.
- [ ] 2.2 Register `hotlist.fold_groups` and connect it to the outline and its revision. Verify with catalog snapshot and dispatch tests: fold, unfold, all, repeat without a write, unknown ID changes nothing, and favorites file bytes and revision unchanged.
- [ ] 2.3 Add the CLI product loop in `apps/quickthorn-cli/tests/favorites_outline.rs` with fresh processes: save grouped favorites and visit other folders, query the outline, fold, reopen, query again, search text that matches an unsaved folder, open it and assert the pane's listing. Verify the test fails when folding or the second section is disabled.

## 3. Quick menu without recents

- [ ] 3.1 Remove the Recent and Suggested sections from the core quick-menu view and its API type, updating snapshots. Verify with updated core and CLI tests that favorites, project rows, caps and digit slots are unchanged.
- [ ] 3.2 Update the desktop and terminal quick menus, including More opening the Favorites view. Verify with `FavoritesQuickMenu` DOM tests and TUI quick-menu tests, including an unavailable store.

## 4. Desktop picker: views and list

- [ ] 4.1 Replace the source filters with the five ordered views, opening on Favorites, and make the live picker shortcut go to the next view. Verify with DOM tests: opens on Favorites, second press reaches Recent with and without a project, rebound shortcut, favorite-ID chord does nothing, text is kept, and Escape still clears then closes.
- [ ] 4.2 Move `FolderPickerController` to outline windows of at most 200 positions with continuous scrolling, and remove the pager. Verify with controller tests: movement and jumps past the loaded window, a refused revision reloading around the selected ID, late replies ignored, and an outside insertion keeping the selection.
- [ ] 4.3 Render one-line rows with aligned name and path columns, group headings, the Not in favorites divider and the detail line, leaving transfer-destination rows as they are. Verify with DOM tests for same-named folders, pairs, aliases, quick keys, recorded failures, dynamic favorites and accessible names, and a source test that destination rows are unchanged.
- [ ] 4.4 Add folding by click and keyboard, Fold all, group jumps and the sticky heading, all through `hotlist.fold_groups`. Verify with DOM tests for every key in the `desktop-overlays` delta, including Left and Right moving the caret while text is typed.

## 5. Desktop picker: actions and states

- [ ] 5.1 Move Add both panes as pair into the Add menu and Open group as tabs into headings and the Open menu, keeping the over-limit confirmation, and offer Add to favorites for unsaved results. Verify with the updated places, project and suggestion DOM tests.
- [ ] 5.2 Check the empty, no-match, unavailable-store, failed-open, moved-folder and invalid-project states in the new layout. Verify with DOM tests that each cause and its recovery action stay visible and that an invalid project marks its view button in text as well as color.
- [ ] 5.3 Update Keyboard Help and command wording for the new shortcut meaning and keys. Verify with Help tests using a rebound shortcut.

## 6. Terminal picker

- [ ] 6.1 Render the outline in `apps/quickthorn-tui/src/favorites.rs`, replacing the separate pairs and groups lists, with the same views and order. Verify with render tests at 80 and 120 columns and a comparison of the drawn order with the core outline.
- [ ] 6.2 Add view switching with F2 and the picker shortcut, folding, heading selection and opening a group from a heading or member, with visible hints. Verify with key tests, including pairs with a dynamic side keeping Left and Right, and a resize keeping the selection.
- [ ] 6.3 Add a real-PTY check of the release binary in `apps/quickthorn-tui/tests/`: favorites only on the first press, Recent on the second, fold, restart, still folded, open a favorite and assert the listing.

## 7. Documentation and acceptance

- [ ] 7.1 Update `docs/user-guide.md`, `docs/running-quickthorn.md`, `docs/tc-migration.md`, `docs/favorites-store.md` and `docs/AGENT-INDEX.md`. Verify that every key and command named there matches the catalog and that no page still describes the All view as something the pickers show.
- [ ] 7.2 Extend the native desktop suite with a favorites-only picker spec using made-up folders: views, folding across a restart, typing an unsaved folder, a pair, a group opened as tabs, and scrolling 200 favorites. Verify by asserting pane listings and tab strips, and by updating the existing favorites specs only where the approved behavior changed.
- [ ] 7.3 Compare the picker with the approved mockup at 3, 30 and 200 favorites in Daylight and Night, at 1280×800 and 1024×768, with enlarged UI and a narrow split. Record the outcome in words; do not commit captures.
