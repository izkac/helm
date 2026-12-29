# Quickthorn Desktop UX Audit & Remediation Plan — 2026-11-20

Goal: make Quickthorn desktop trustworthy, pleasant, and genuinely keyboard-first — matching or
exceeding Total Commander, Double Commander, Directory Opus, and OneCommander on daily
file-management workflows.

- **Build audited:** fresh release build of `target/release/quickthorn-desktop.exe` from
  `master` `1460bc4b` (built 2026-11-20, Windows 10, WebView2, 1280×800 and 960×700).
- **Method:** isolated release instance (own settings, session, queue, hotlist,
  connections, and WebView profile) driven over CDP with real keyboard and mouse events
  against a local sandbox (nested folders, empty folder, hidden/read-only/Unicode/multi-dot
  files, a 2 MB / 30,000-line log, a binary file, a PNG image, a 300-file folder, a
  Windows ZIP archive, and a multi-rename batch). Every screen was checked for DOM focus,
  keyboard flow, visual layout, and disk outcome; key root causes were verified in source.
- **Status:** proposed remediation plan (not yet committed scope). Complements and
  consolidates still-open items from the
  2026-11-17 desktop UX audit (Phase 6 polish) and the
  2026-11-19 favorites & networking review
  (remaining FV/NW items) with new end-to-end findings across the whole product.
- **Severity:** **P0** broken core feature, lost keyboard control, or silent failure ·
  **P1** daily keyboard/UX friction or major competitor gap · **P2** visual polish,
  wording, and consistency.

---

## 1. Executive verdict

Quickthorn already has real visual and architectural strengths: the **Night Quickthorn** dark theme,
**Find files** (`Alt+F7`) dialog, **Settings → Appearance** live sample preview,
streaming **Viewer** (`F3`) text search on large files, and the recently fixed
**Locations** (`Alt+F1`/`F2`) and **SFTP sign-in** flows feel clean and modern.

However, **keyboard-first daily use is not yet reliable**, and several flagship Total
Commander features are either **silently broken**, **unwired in the desktop frontend**, or
**disabled on Windows**:

1. Switching panes with `Tab` (and startup / several dialogs) does not move DOM focus to
   the active pane's list, silently breaking plain-letter **Type-to-Jump**.
2. **`Alt+F5` (Pack)**, **`Num +` (Select by Pattern)**, and **`Num -` (Deselect by
   Pattern)** are bound in core and advertised in `F1` Help and `Ctrl+P`, yet have **no
   desktop UI prompt** and silently do nothing.
3. **Global Undo (`Ctrl+Z`)** is completely disabled on Windows for *every* file
   operation because local mutation proof is hardcoded to Linux (`cfg!(target_os = "linux")`).
4. **`Space`** never renders computed directory sizes in the Size column (`formatSize`
   unconditionally returns `"—"` for directories).
5. The **Conflict card** does not isolate global shortcuts (allowing `F8` Delete to stack
   on top of it) and overlaps the progress bar and footer.
6. **Windows ZIP archives** (`\` separators) flatten nested paths to the root, **Viewer**
   opens binary files as garbled text and renders small PNGs blank, and **Find → Show in
   pane** disables selection, sorting, and filtering.

---

## 2. Competitor benchmark summary

| Capability | Total Commander / Double Commander | Directory Opus / OneCommander | Quickthorn (`1460bc4b`) |
| --- | --- | --- | --- |
| **Switch pane + type-to-jump** | Instant everywhere | Instant everywhere | **Broken** after `Tab`, startup, and several dialogs (DOM focus mismatch) |
| **Pattern select (`Num +`/`-`/`*`)** | Signature workflow with presets/history | Built-in wildcard/filter select | **`Num +` / `Num -` unwired** (`Num *` works) |
| **Dir size on `Space`** | Immediate recursive size in Size column | Inline or on-demand folder sizes | **Always `—`** in Size column |
| **Breadcrumbs & inline path edit** | Tail-visible path + inline edit | Tail-visible crumbs + `Ctrl+L` edit | **Scrolled to root** (`C > Users…`), scrollbar hides current folder; no inline edit |
| **Copy / Move / Conflict / Pack** | Instant handoff, highlights newer/larger, `Alt+F5` pack | Rich conflict diff + queue | Instant handoff (good), but conflict leaks keys & overlaps footer; **`Alt+F5` unwired** |
| **Undo (`Ctrl+Z`)** | N/A in TC; full undo in Explorer/DOpus | Full local undo | **Disabled on Windows** for every operation |
| **Archive browsing** | Folder tree (`/` and `\`), timestamps, pack/unpack | Transparent ZIP/7z | **Windows `\` ZIP entries flatten to root**, no timestamps, no Pack UI |
| **Find → Feed to pane** | Full listing: select, sort, filter, batch ops | Full file collection with all ops | **Read-only**: selection, sort, filter, and refresh disabled |
| **Viewer (`F3`) & Quick View (`Ctrl+Q`)** | Auto binary/hex, image view, folder stats in `Ctrl+Q` | Rich image/hex/folder preview | Fast streaming text search; **binary opens as text, images blank, folders empty** |
| **Multi-Rename (`Ctrl+M`)** | `[N]` `[E]` `[C]` mask, regex, presets, side-by-side table | Full mask + regex + preview table | **Search/Replace only**, undocumented `[C]`, cramped 3-line stacked preview |
| **Visual polish & theming** | Dated classic Win32 UI | Modern polished UI | **Strength** — clean layout, Night Quickthorn theme, modern Find & Settings |

---

## 3. Complete findings catalog

### 3.1 P0 — Broken core features, focus & modal isolation

| ID | Area | What happens | Verified cause / location |
| --- | --- | --- | --- |
| **UX-01** | Focus / Type-to-Jump | At startup DOM focus is on `BODY`. Pressing `Tab` switches `activePane` visually, but DOM focus stays on the previous pane's scroller (`pane-right-rows`) or `BODY`. Focus also drops to `BODY` after `Shift+F4`, `Alt+Down` → `Esc`, `Browse network`, and starting a search in `Find files`. Whenever DOM focus is not on the active pane's rows, plain-letter Type-to-Jump silently does nothing. | Pane switching and several overlay close paths do not focus `[data-testid="pane-{active}-rows"]`. |
| **UX-02** | Pack & Pattern Select | `Alt+F5` (`file.pack`), `Num +` (`select.pattern`), and `Num -` (`select.pattern_deselect`) silently do nothing — both by keyboard chord and when invoked from `Ctrl+P` Command Palette. (`Num *` works.) | `apps/quickthorn-desktop/frontend/src/keys/namePrompt.ts:21` lists only `["file.mkdir", "file.create"]`; no prompt exists in `quickthorn-desktop` for `file.pack`, `select.pattern`, or `select.pattern_deselect`. |
| **UX-03** | Windows Undo (`Ctrl+Z`) | After *every* local file op on Windows (Copy, Move, Rename, Mkdir, New file, Multi-rename, Trash), Undo stays disabled with raw tooltip `provider published /C/Users/... without a strong mutation proof`. | `crates/quickthorn-vfs/src/local_undo.rs:155` hardcodes `stable_identity_supported() -> cfg!(target_os = "linux")`; `crates/quickthorn-ops/src/runner.rs:238` marks all non-Linux mutations `Irreversible`. |
| **UX-04** | Dir size (`Space`) | Pressing `Space` on a folder selects it, but Size stays `—` and footer reports `1 unknown size` indefinitely, contradicting the context menu label *"Toggle Selection and Compute Size"*. | `apps/quickthorn-desktop/frontend/src/panel/format.ts:24` unconditionally returns `"—"` when `row.is_dir` because `Row` lacks a flag distinguishing computed dir size from OS inode size. |
| **UX-05** | Conflict modal isolation | While the Conflict card is open, global pane shortcuts (`Tab`, `F8`, `Shift+Delete`) still fire behind it; `F8` opens `Delete to Trash?` on top of the active Conflict prompt. Visually, the floating card covers the progress bar, right footer, and `History`/`Undo` buttons. | Conflict card is rendered non-modally without blocking workspace chord routing, anchored over the lower-right chrome. |
| **UX-06** | Windows ZIP archives | Standard Windows ZIP files (e.g. PowerShell `Compress-Archive`, which writes `\` separators) display nested entries like `docs\guide.md` as flat files at the archive root, with `Modified: —` for all entries. | Archive path parsing does not normalize `\` into `/` directory hierarchy and omits entry mtimes. |
| **UX-07** | Viewer & Quick View (binary & images) | (a) `Auto` mode opens `sample.bin` (`0x00..0xFF`, starting with NUL bytes) as garbled `text · utf8-lossy` instead of **Hex**. (b) `icon.png` (valid 4×4 PNG) renders a completely blank white viewport in `F3` Viewer (no image, no dimensions/format readout; focus lands on the Fullscreen button) and blank in `Ctrl+Q` Quick View with a nonsensical `4%` indicator. | Binary sniffing threshold / auto-mode selection in `crates/quickthorn-core/src/viewer/`; image preview rendering & focus in `apps/quickthorn-desktop/frontend/src/overlays/FilePreview.tsx` & `ViewerOverlay.tsx`. |
| **UX-08** | Inline rename race | Pressing `Shift+F6` on `config.json` right after `Shift+F4` creates a sibling file triggers a stuck banner: *"Rename of config.json in the left pane no longer in the listing — Resume rename or Discard"*, even though `config.json` is still present and under the cursor. | Directory arrival invalidates the captured row identity for an unrelated sibling during inline rename capture. |

### 3.2 P1 — Daily keyboard & UX friction, competitor gaps

| ID | Area | What happens | Prior audit link |
| --- | --- | --- | --- |
| **UX-09** | Breadcrumb bar & path editing | Long paths stay scrolled to `scrollLeft = 0` (`C > Users > Irena > AppData > Local > Temp > quickthorn-ux-ev`) with a horizontal scrollbar, hiding the current folder. Clicking the root icon (`breadcrumb-0`, `target="/"`) does nothing on Windows. No inline click/`Ctrl+L` path editor. | New |
| **UX-10** | Find → Show in pane | Feeds hits into a read-only pane with *"Sort, filter, selection and Refresh are off for find results"*. Rows still render unusable checkboxes, the original folder breadcrumb stays visible underneath, and the relative folder path is glued to the filename (`item_002.txt many_files`). | New |
| **UX-11** | Multi-Rename (`Ctrl+M`) | Only exposes `Search`, `Replace`, `Start`, `Step`, `Width`, `Case` — no filename mask (`[N]`, `[E]`, `[C]`, `[YMD]`), no regex toggle, no hint that `[C]` works inside `Replace` (`multi_rename.rs:8`), and a cramped 3-line stacked preview showing only ~3.5 rows instead of an `Old Name \| New Name` table. | New |
| **UX-12** | `F7` New Folder | Nested paths like `new_dir_test/sub_nested` close the dialog silently without creating anything, leaving a failed job titled **`Mkdiring sub_nested — Finished with 1 error`** in the activity row. | New |
| **UX-13** | Selection clear & range behavior | (a) No keyboard way to clear selection (`Esc`, `Ctrl+Shift+A` do nothing; `Num -` is unwired). (b) `Shift+Arrows` wipes out existing `Insert`/`Space` marks (breaks TC muscle memory). (c) Empty Quick Filter bar (`Ctrl+F`) stays open across `Esc` and folder changes, misaligning pane headers. (d) `F2` is unbound (Windows Explorer/DOpus/DC rename instinct). | Partial `K5` |
| **UX-14** | Delete dialogs | Permanent Delete uses a calm **blue** primary button instead of red danger, while Trash styles its subtitle in **red**; orange focus outline wraps the whole `<dialog>` instead of the active button; Trash places `Delete permanently` directly adjacent to `Delete`; Trash still displays raw ``delete to trash of `/C/...` requires confirmation``. | Partial `U3` |
| **UX-15** | Dialog focus & context menu | (a) `History (Alt+Down)` opens with focus on **`Cancel`** and uses developer jargon (*"Back and forward stacks"*). (b) Right-click in the **inactive** pane does nothing. (c) Right-click in the active pane marks the row and leaves it selected after `Esc`. | `F5`, `K5` |
| **UX-16** | Command Palette & Keyboard Help | (a) `Ctrl+P` opens with 15 unbound internal plumbing commands (`connections.attempt.*`, `select.context_*`) at the top and displays raw dot-IDs. (b) `F1` Keyboard Help puts picker-scoped overrides (`F3 Open pair…`, `F5 Copy selection here`) at the top of *All commands* ahead of global shortcuts, and keycap badges are vertically misaligned half a row below their labels. | `K4` + new |
| **UX-17** | Favorites & Network carryovers | Favorites Manager still stacks over the picker, still reads like a config file (`Kind`, `Target type`, `Folder type`, `View preset`, `Reload store`), and lacks Edit/Rename/Remove on picker rows. `Browse network` opens a new tab instead of navigating in place. `Locations` repeats `C:` / `/C` with non-button orange `Open` labels. | `FV2–FV6`, `NW12`, `NW15` |

### 3.3 P2 — Visual polish, wording & consistency

| ID | Area | Issue | Prior audit link |
| --- | --- | --- | --- |
| **UX-18** | Row descender clipping | `.row__name` has `height: 15.59px` vs `scrollHeight: 16px` with `overflow: hidden`, shaving the bottom off `g`, `p`, `q`, `y` (`icon.png` reads `icon.pnq`, `IMG_001.jpg` reads `IMG_001.jpq`) — also visible in Settings' `Sample listing`. | New |
| **UX-19** | Selected checkboxes | Checked row checkboxes render as plain solid white squares with no checkmark tick on the blue selection bar. | `W4` |
| **UX-20** | Function-key bar & dead bottom strip | Delete button reads **`Delete Delete`** instead of **`F8 Delete`**; `Ctrl+P Commands` clips at 960px. A permanent ~24px bottom strip holds only the word `Quickthorn` (plus transient errors add a *fourth* bottom bar). | New |
| **UX-21** | POSIX VPaths on Windows | `/C/Users/...` appears in Copy/Move, Conflict, Delete, History, Viewer, Quick View, Find, Favorites, Locations, tab tooltips, and Undo tooltips. | `D7`, `W1`, `FV9` |
| **UX-22** | Mixed byte units | Pane footers/lists use `GB`/`MB`, Locations/Viewer use `GiB`/`MiB`, Copy/Move use raw `bytes` (`Total: 76 bytes`). | `D7`, `W2` |
| **UX-23** | Columns & sort arrow | Sort arrow sits at the far right edge of `Name` next to `Ext` (`Name      ↑ Ext`), looking attached to `Ext`. Columns are not resizable; `Modified` truncates time at 960px; extension duplicates in `Name` + `Ext`. | `L4` + new |
| **UX-24** | Splitter reset | Double-clicking the center pane splitter does not reset to 50/50. | `W5` |
| **UX-25** | Conflict readability | Repeats full path 3×; does not visually highlight which file is newer or larger. | New |
| **UX-26** | Context menu wording & gaps | Uses raw command titles (*"Open, Enter or Launch"*, *"Toggle Selection and Compute Size"*); missing `Pack…`, `Open Terminal Here`, and `Quick View`. | New |
| **UX-27** | Viewer duplicate `Wrap` | Toolbar `Wrap` button and Search bar `☑ Wrap` checkbox both toggle line-wrap instead of wrap-around search. | New |
| **UX-28** | Quick View on folders | Displays *"Nothing to preview."* instead of folder summary (file/folder counts, total size). | New |
| **UX-29** | Settings menu & themes | Lists both `Night Quickthorn` and `Dark` with nearly identical black swatches and no explanation; no `Ctrl+,` shortcut for Settings. | New |
| **UX-30** | Connect to server layout | `Target pane: left` is uneditable text; address hint aligns under the label column instead of the input column. | `NW16` |
| **UX-31** | Tab management gaps | Missing tab context menu (Lock tab, Duplicate tab, Close others) and `Ctrl+Shift+T` reopen closed tab. | New |

---

## 4. Phased execution plan

Each phase is scoped for 1–2 OpenSpec changes. Every fix ships with a regression test
that fails first (P4) — work-count/state assertions in `cargo test` and Vitest, plus a
native desktop verification pass over CDP (same method as this audit).

### Phase A — Keyboard focus, modal isolation & safe dialogs (P0/P1)

**Scope:** `UX-01`, `UX-05`, `UX-14`, `UX-15`

1. **Active-pane DOM focus invariant (`UX-01`)**
   - Centralize focus restoration in `apps/quickthorn-desktop/frontend/src/main.tsx`: whenever
     startup completes, `panel.switch` (`Tab`) runs, a tab closes, or any modal/menu/drawer
     closes without handing focus to another overlay, focus `[data-testid="pane-{active}-rows"]`.
   - Keep focus inside `Find files` results after `Enter` starts a search.
   - *Verify:* launch → type prefix immediately (jumps); `Tab` → type prefix (jumps in
     right pane); `Shift+F4` → type prefix (jumps); `Alt+Down` → `Esc` → type prefix (jumps).
2. **True modal isolation & layout for Conflict review (`UX-05`, `UX-25`)**
   - Route Conflict through the modal overlay gate so workspace chords (`Tab`, `F8`,
     `Shift+Delete`, etc.) cannot fire while a conflict awaits an answer.
   - Position Conflict cleanly (centered modal or docked without covering the activity
     progress bar / footer / History / Undo). Show filename once, native paths, and
     highlight newer mtime / larger size.
   - *Verify:* trigger conflict → press `Tab` and `F8` (ignored, no stacked dialog) →
     press `S` / `O` / `U` / `Enter` → conflict resolves and focus returns to active pane.
3. **Delete & History dialog focus and safety (`UX-14`, `UX-15`)**
   - Give Delete buttons real DOM focus (visible focus ring on the chosen button, never on
     the outer `<dialog>`). Style permanent Delete as red danger; remove red styling from
     Trash subtitle; remove internal `requires confirmation` line; separate `Delete
     permanently` from `Delete` in the Trash prompt (or move it behind Shift/secondary).
   - Focus the list/primary item in `History (Alt+Down)` (or replace the modal with an
     anchored dropdown menu like TC) and replace *"Back and forward stacks"* copy.
   - *Verify:* `Alt+Down` → `Enter` navigates instead of cancelling; `F8` / `Shift+Delete`
     visual & focus check.
4. **Right-click context menu behavior (`UX-15`, `UX-26`)**
   - Right-click in the inactive pane activates that pane (or scopes cleanly) and opens the
     context menu.
   - Right-clicking an unmarked row targets that row while preserving all marks.
   - Shorten menu labels (`Open`, `Cut`, `Copy`, `Paste`, `Rename`, `Delete`) and add
     `Pack…`, `Quick View`, and `Open Terminal Here`.
   - *Verify:* right-click in the inactive pane opens the menu. Check the same marks
     before opening, with the menu open, and after `Esc`.

### Phase B — Wire missing core TC capabilities (P0/P1)

**Scope:** `UX-02`, `UX-03`, `UX-04`, `UX-10`, `UX-13`

1. **Desktop prompts for `Alt+F5`, `Num +`, `Num -` (`UX-02`)**
   - Add `file.pack` to `namePrompt.ts` (or a dedicated Pack dialog with archive name,
     destination folder defaulting to the other pane, and format picker `.zip`/`.tar.gz`).
   - Add a lightweight Pattern Select / Deselect modal for `select.pattern` (`Num +`) and
     `select.pattern_deselect` (`Num -`) with wildcard input (default `*.*`), focus on the
     input, recent pattern history, and `Enter`/`Esc` handling.
   - *Verify:* `Num +` → `*.txt` → `Enter` selects matching files; `Num -` deselects them;
     `Alt+F5` → `out.zip` → `Enter` creates a valid archive in the other pane.
2. **Computed directory size on `Space` (`UX-04`)**
   - Add an explicit `size_known: bool` (or `Option<u64>` / `DirSizeState`) field on `Row`
     in `quickthorn-api` (snapshot update + ADR if schema bumps) so core distinguishes OS inode
     size from a `select.toggle_size` computed total.
   - Update `formatSize` in `apps/quickthorn-desktop/frontend/src/panel/format.ts` to display
     computed directory sizes while keeping uncomputed folders as `—`.
   - *Verify:* `Space` on `many_files` displays its computed size in the Size column and
     updates the footer byte total without `unknown size`.
3. **Windows local Undo support (`UX-03`)**
   - Implement Windows file-identity / mutation proof in `crates/quickthorn-vfs/src/local_undo.rs`
     (e.g. `GetFileInformationByHandle` volume serial + 64-bit file index + content hash,
     matching the Linux inode+dev+hash safety contract) so Copy, Move, Mkdir, New file,
     Rename, and Multi-rename can be undone safely on Windows NTFS.
   - Where an action is genuinely irreversible (e.g. native Recycle Bin restore if
     unsupported), show a short plain-language reason instead of raw internal Rust errors.
   - *Verify:* `cargo test -p quickthorn-vfs -p quickthorn-ops` on Windows + desktop `F5` Copy → `Ctrl+Z`,
     `Shift+F4` → `Ctrl+Z`, `F7` → `Ctrl+Z`, `Shift+F6` → `Ctrl+Z`, `Ctrl+M` → `Ctrl+Z`.
4. **Selection clear, `Shift` range, empty filter close & `F2` (`UX-13`)**
   - `Escape` in an active pane: (1) close empty Quick Filter bar if open, (2) clear active
     Type-to-Jump, (3) clear selection if non-empty.
   - Decide & document TC vs Explorer `Shift+Arrows` selection rule (prefer preserving
     existing `Insert`/`Space` marks or exposing a setting matching TC default).
   - Bind `F2` as a secondary rename alias (or include it in the default Windows keymap)
     after checking `docs/ARCHITECTURE.md` §7.
5. **Actionable Find → Show in pane (`UX-10`)**
   - Enable selection, sorting, and batch file ops (`F3`, `F5`, `F6`, `F8`, `Alt+F5`,
     `Ctrl+M`) on fed Find results; hide the misleading parent folder breadcrumb bar while
     in Find Results mode and show relative folder in a clean dedicated Location column.

### Phase C — Archives, Viewer, Quick View, Inline Rename & Mkdir (P0/P1)

**Scope:** `UX-06`, `UX-07`, `UX-08`, `UX-12`, `UX-27`, `UX-28`

1. **Windows ZIP hierarchy & timestamps (`UX-06`)**
   - Normalize `\` to `/` when indexing ZIP member paths in `crates/quickthorn-vfs` and populate
     member `mtime` from ZIP headers.
   - *Verify:* `Compress-Archive` ZIP opens with a navigable `docs/` folder containing
     `guide.md` and non-empty Modified dates.
2. **Viewer binary auto-detect & image rendering (`UX-07`, `UX-27`)**
   - Fix `Auto` mode detection in `crates/quickthorn-core/src/viewer/` so files containing NUL
     bytes or high non-UTF-8 control ratios open in **Hex** mode automatically.
   - Fix image rendering in `FilePreview.tsx` / `ViewerOverlay.tsx` (verify data URI /
     scaling / checkerboard backdrop for small images, show `PNG · W×H · size` metadata,
     remove `%` scroll indicator for images, and avoid landing initial focus on Fullscreen).
   - Fix the duplicate `Wrap` checkbox in the viewer search bar (either remove it or make
     it wrap-around search).
3. **Quick View folder summary (`UX-28`)**
   - When `Ctrl+Q` targets a directory, show bounded async folder summary (item count,
     subfolder count, total size) instead of *"Nothing to preview."*
4. **Inline rename race & `F7` nested folder creation (`UX-08`, `UX-12`)**
   - Ensure sibling arrivals during inline rename do not invalidate an unchanged row's
     rename target.
   - Support nested path creation (`a/b/c` and `a\b\c`) in `F7` `file.mkdir` (or validate
     inline with clear feedback before closing), and replace `"Mkdiring"` with `"Creating
     folder"`.

### Phase D — High-visibility UX & daily ergonomics (P1/P2)

**Scope:** `UX-09`, `UX-11`, `UX-16`, `UX-17`, `UX-21`, `UX-22`

1. **Breadcrumbs & inline path bar (`UX-09`)**
   - Collapse leading ancestor segments into an ellipsis dropdown (`… > sandbox >
     left_work`) so the current folder is always visible without a horizontal scrollbar.
   - Wire clicking the root/home icon on Windows (e.g. open Locations or drive root) and
     add inline path editing (`Ctrl+L` or clicking empty bar space).
2. **Native Windows paths & unified byte units (`UX-21`, `UX-22`)**
   - Route every user-visible path (dialogs, conflict card, history, viewer, find,
     favorites, locations, tooltips) through the native path formatter on Windows.
   - Standardize on one byte-unit family across pane footers, file sizes, Locations,
     Copy/Move dialogs, and Viewer.
3. **Command Palette & Keyboard Help clarity (`UX-16`)**
   - Hide internal plumbing commands (`connections.attempt.*`, `select.context_*`) from
     user-facing `Ctrl+P` by default; rank recent and bound commands first; hide raw
     command IDs outside a developer toggle.
   - Reorder `F1` Keyboard Help so core File/Navigation/Pane shortcuts appear first and
     picker-scoped chords appear in their own section below; fix keycap vertical alignment.
4. **Multi-Rename upgrade (`UX-11`)**
   - Add a rename mask field (`[N]`, `[E]`, `[C]`) with clickable token pills, regex
     toggle, and a compact side-by-side `Old name | New name | Status` table.
5. **Favorites & Network UX carryovers (`UX-17`, `UX-30`)**
   - Replace stacked Favorites picker → Manager modals with single-layer navigation;
     simplify Manager form (`Name`, `Path`, `Group`, `Quick key` first; `Advanced`
     collapsed; fixed footer); add Edit/Rename/Remove to picker rows.
   - Open `Browse network` in the current tab; clean up Locations `C:`/`/C` duplication
     and Connect to server field alignment.

### Phase E — Visual polish & power-user finishing touches (P2)

**Scope:** `UX-18`, `UX-19`, `UX-20`, `UX-23`, `UX-24`, `UX-29`, `UX-31`

1. **Typography & selection chrome (`UX-18`, `UX-19`, `UX-20`)**
   - Fix `.row__name` line-height/vertical overflow so descenders (`g`, `p`, `q`, `y`) are
     never clipped (including in Settings' `Sample listing`).
   - Draw a crisp checkmark inside selected checkboxes.
   - Rename `Delete Delete` → `F8 Delete` on the function-key bar, handle narrow widths
     gracefully, and fold the mostly empty bottom `Quickthorn` bar into the activity row.
2. **Columns, sorting & splitter (`UX-23`, `UX-24`)**
   - Place the sort arrow directly next to the active column label (`Name ↑`).
   - Add persisted drag-resizable columns and compact narrow-width date formatting.
   - Reset splitter to 50/50 on double-click.
3. **Settings & tab ergonomics (`UX-29`, `UX-31`)**
   - Clarify or deduplicate `Night Quickthorn` vs `Dark` in the Settings theme menu and bind
     `Ctrl+,` to Open Settings.
   - Add tab context menu (Lock, Duplicate, Close others) and `Ctrl+Shift+T` reopen closed
     tab.

---

## 5. Specs & decisions to settle before implementation

- **`Row` directory size flag (`UX-04`):** adding an explicit computed-size indicator on
  `quickthorn_api::Row` updates API snapshots (`insta`) and warrants a brief ADR or spec delta
  on `frontend-api` / `listing-engine`.
- **Windows mutation proof (`UX-03`):** extending `local_undo.rs` beyond Linux should
  update the undo/recovery spec and record NTFS identity guarantees (volume serial +
  file index + content hash) in an ADR.
- **Selection & Escape conventions (`UX-13`):** clarify in `openspec/specs/selection-model`
  and `docs/ARCHITECTURE.md` §7 whether `Escape` clears selection, whether `Shift+Arrows`
  preserves `Insert`/`Space` marks (TC) or replaces them (Explorer), and whether `F2` is
  a default secondary rename binding.
- **Fed Find results (`UX-10`):** lifting read-only restrictions on fed Find panes needs
  a spec update on `find-session` / `file-panel` covering cross-directory selection and
  batch operations.

---

## 6. What already works well (preserve during fixes)

- **Night Quickthorn** dark theme and overall visual calmness.
- **Streaming Viewer (`F3` → `Ctrl+F`)** fast search and highlighting in 30k-line / 2 MB
  files with proper focus return on `Escape`.
- **Find files (`Alt+F7`)** two-column layout, live result filtering, sorting, pagination,
  and hide-on-Escape workflow.
- **Settings → Appearance** live `Sample listing` preview for Theme, Density, and Icon size.
- **Quick Filter (`Ctrl+F`) → `ArrowDown`** smoothly transferring cursor into results.
- **Empty folders** showing `..` with a clean empty hint below, and `Backspace`
  remembering the exited folder cursor.
- **Locations (`Alt+F1`/`F2`)** keyboard filter and **Connect to server** SFTP Password /
  Key file / SSH agent auth flow.
- **Tabs** (`Ctrl+T`, `Ctrl+W`, `Ctrl+Tab`, `Ctrl+Shift+Tab`) and **TC sort chords**
  (`Ctrl+F3..F6`).
