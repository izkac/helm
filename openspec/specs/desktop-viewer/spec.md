# desktop-viewer Specification

## Purpose
Describe how F3 opens the selected file on the desktop and how the reader searches, navigates, and switches preview modes.

## Requirements

### Requirement: F3 opens a viewer window over the active cursor file

The desktop shell SHALL render a modal viewer when `view.open` executes,
presenting the file through the shared file-preview surface: text mode shows
lines in a virtualized scroller whose scrollbar represents the file (the
indexed prefix while text indexing is incomplete, exact totals for hex), and
scrolling requests further bounded windows — no paging buttons. Hex mode
shows offset/hex/ascii rows the same way; image mode shows the decoded
preview when core provides one and an explicit too-large state otherwise.
The image preview SHALL sit on a checkerboard backdrop; images whose longer
side is under 256 px SHALL be scaled up by a whole factor with pixelated
rendering so tiny icons stay visible, and the status SHALL read
`FORMAT · W×H · size` with no position percentage. On open, keyboard focus
SHALL land on the preview body (the text/hex scroller or the image frame),
not on a header control.
The viewer SHALL never request the whole file: every read is a bounded
window, so a multi-gigabyte file stays within the viewer's memory
discipline. Session metadata (path, resolved mode, encoding, size) SHALL be
visible, together with the window's position in the file as a percentage
derived from the reported window byte position. Text SHALL be selectable,
a wrap toggle SHALL be available in text mode, and core-provided syntax
spans SHALL render with theme-token styling in both light and dark themes.

The viewer dialog SHALL open large by default (at least 90% of the shell
window in both dimensions on common desktop sizes) and SHALL offer a
maximize/restore control — reachable by button, by Alt+Enter, and by
double-clicking the header — that fills the shell window edge to edge. The
maximized preference SHALL persist through the settings store
(`viewer.maximized_f3`) so the viewer reopens in the state it was last
used. The chrome SHALL be structured as a header (file identity and window
controls), a toolbar (mode selection as a segmented control, the wrap
toggle, and buttons surfacing viewer search and go-to-line), the preview
filling the remaining space, and a status bar carrying the session
metadata and position; styling SHALL use theme tokens only and hold in
both light and dark themes.

While a window fetch is in flight, at most one fetch SHALL be outstanding
with at most one queued rerun that re-reads the scroll position when it
runs, and a landed window from a superseded session, mode, or path MUST NOT
be presented.

#### Scenario: Text file opens on F3
- **WHEN** the cursor is on a text file and F3 is pressed
- **THEN** the viewer window opens showing the first text window with the file's path and resolved mode, and scrolling requests further bounded windows

#### Scenario: Huge file stays bounded
- **WHEN** the viewer scrolls through a file larger than memory would allow to load whole
- **THEN** only bounded windows are requested and the interface remains responsive with honest loading states

#### Scenario: Image preview honesty
- **WHEN** the viewed file is an image exceeding the preview cap
- **THEN** the viewer shows format and dimensions with an explicit too-large-for-preview state instead of a broken or empty image

#### Scenario: Tiny image is visible and described
- **WHEN** the viewed file is a valid 4×4 PNG within the preview cap
- **THEN** the image renders scaled up with pixelated rendering on a checkerboard, the status reads `PNG · 4×4 · <size>` without a percentage, and the preview body holds keyboard focus

#### Scenario: Scrollbar-driven deep read
- **WHEN** the user drags the viewer's scrollbar deep into a large text file
- **THEN** the window for that position is fetched and rendered, the
  position percentage reflects the window's byte position, and no
  intermediate stale window is presented after the target window lands

#### Scenario: Syntax spans render
- **WHEN** a source file whose extension core recognizes is viewed in text
  mode
- **THEN** keyword, comment, and string spans from the wire render with
  distinct theme-token styling, and unmarked text renders plain

#### Scenario: Maximize fills the window and persists
- **WHEN** the user toggles maximize (button, Alt+Enter, or header
  double-click), closes the viewer, and opens another file with F3
- **THEN** the dialog fills the shell window edge to edge before closing,
  and the next viewer opens already maximized

#### Scenario: Restore returns to the large default
- **WHEN** a maximized viewer's restore control is activated
- **THEN** the dialog returns to the large default size and the persisted
  preference records the restored state

#### Scenario: Search and go-to-line are discoverable
- **WHEN** the viewer toolbar's search (or go-to-line) button is activated
- **THEN** the same search (or goto) bar opens as the Ctrl+F (or Ctrl+G)
  shortcut produces

### Requirement: Viewer mode switching and navigation use the core commands
Mode changes SHALL dispatch `view.set_mode` and re-query; goto SHALL dispatch
`view.goto`; closing (F3 again, Esc, or the close affordance) SHALL dispatch
`view.close` and return focus to the originating pane. The viewer SHALL register in the
overlay suppression set so workspace chords do not leak while it is open.

#### Scenario: Switch to hex
- **WHEN** the user switches the open viewer to hex mode
- **THEN** `view.set_mode` is dispatched and the window re-renders as hex rows from a fresh query

#### Scenario: Close restores focus
- **WHEN** the viewer is closed with Esc
- **THEN** `view.close` is dispatched, the dialog closes through its single close path, and keyboard focus returns to the active pane

### Requirement: Ctrl+Q quick-view renders in the inactive pane

While quick-view is enabled, the inactive pane SHALL render the quick-view
session through the same shared file-preview surface as the F3 viewer —
virtualized scrolling, syntax spans, wrap toggle, selectable text, honest
states, and position percentage — with pane-appropriate chrome (name, size,
mode, position). The mouse wheel over the preview SHALL scroll the preview
without moving keyboard focus; workspace chords SHALL remain live —
quick-view is not a modal surface. Cursor-follow reloads SHALL be coalesced
(a trailing debounce) so a held-key movement burst produces a bounded number
of reloads, and a stale cursor target's window MUST NOT be presented after a
newer target's window. Toggling Ctrl+Q again SHALL restore the normal panel.
When the cursor is on a folder, the pane SHALL show core's folder summary
(name, file and folder counts, total size, and a counting / lower-bound note
while not final) instead of "Nothing to preview.".

Clicking anywhere in the quick-view pane, or pressing a key bound to
`panel.switch` (Tab by default) outside the preview, SHALL focus the preview
and mark the pane visually selected by moving the active-pane top edge onto it:
the file pane loses its edge, its active-pane label turns quiet, and the
listing's cursor is shown as inactive, so one pane at a time carries the edge.
The header SHALL name the key that enters the preview and, while it is focused,
the keys that work there.
Every preview type SHALL be focusable, including images, Git diffs, folder
summaries and loading states. While the preview is focused, the arrow keys,
PageUp/PageDown, Home/End, Space, and Shift+Space SHALL scroll the preview
instead of moving the active pane's cursor; the core active pane SHALL NOT
change. Previews that load one slice at a time SHALL load the neighbouring
slice when PageUp/PageDown (tables and Git diffs) or ArrowLeft/ArrowRight
(tables) is pressed at the edge of the loaded one. N and P SHALL move the
active pane's cursor to the next and previous row, and the preview SHALL stay
focused while its content is replaced. Pressing Esc or Tab while the
preview is focused SHALL return the keyboard to the active pane rows
without switching panes, and clicking a file panel SHALL route the normal
pointer plan (which may switch panes) and return the keyboard to the
listing. Toggling quick-view off while the preview is focused SHALL return
the keyboard to the active pane rows.

#### Scenario: Quick-view follows cursor movement
- **WHEN** quick-view is enabled and the user moves the cursor to another file
- **THEN** the inactive pane re-queries and shows the new file's first window without stealing focus or suppressing chords

#### Scenario: Quick-view on a folder shows its summary
- **WHEN** quick-view is enabled and the cursor is on a folder
- **THEN** the inactive pane shows the folder's file count, folder count and total size, updating while core is still counting

#### Scenario: Toggle off restores the panel
- **WHEN** Ctrl+Q is pressed while quick-view is enabled
- **THEN** the inactive pane returns to its normal listing view

#### Scenario: Preview scrolls without stealing the keyboard
- **WHEN** quick-view is enabled, the preview is not focused, and the user
  wheel-scrolls over the preview then presses Down
- **THEN** the preview shows a deeper window, and Down moves the active
  pane's cursor (which then re-targets the preview)

#### Scenario: Held-arrow burst coalesces reloads
- **WHEN** quick-view is enabled and the active-pane cursor is held moving
  across many files
- **THEN** the preview settles on the final file without ever presenting an
  earlier file's window after a later file's window

#### Scenario: Click focuses the preview and keys scroll it
- **WHEN** the user clicks the quick-view pane and presses PageDown
- **THEN** the pane shows as selected, the preview scrolls a page deeper,
  and the active pane's cursor has not moved

#### Scenario: Tab enters the preview from the listing
- **WHEN** quick-view is enabled and the user presses Tab in the file list and
  then PageDown
- **THEN** the preview is focused and scrolls a page deeper, the core active
  side is unchanged, and the active pane's cursor has not moved

#### Scenario: Skim files without leaving the preview
- **WHEN** the preview is focused and the user presses N, then PageDown
- **THEN** the cursor moves to the next row, the preview shows that file from
  its top, and PageDown scrolls it without another key to refocus

#### Scenario: Held Tab does not bounce
- **WHEN** the user holds Tab down in the file list while quick-view is enabled
- **THEN** the preview is focused once and stays focused until Tab is pressed again

#### Scenario: Esc and Tab return the keyboard to the panel
- **WHEN** the quick-view preview is focused and the user presses Esc (or
  Tab)
- **THEN** keyboard focus returns to the active pane rows, the active side
  is unchanged, and a subsequent Down moves the panel cursor

#### Scenario: Clicking a listing leaves the focused preview
- **WHEN** the quick-view preview is focused and the user clicks a row in a
  file panel
- **THEN** the normal pointer plan runs for that click and subsequent
  navigation keys drive the listing, not the preview

### Requirement: F3 and Ctrl+Q share text search and goto presentation

The desktop SHALL render one shared search/goto surface for the F3 and Ctrl+Q
preview mounts. It SHALL accept a literal needle and Match case choice, present
searching/found/not-found/failed status honestly, mark bounded window matches,
distinguish the active match, and scroll once to each new core navigation
revision. It MUST NOT scan content locally or present a result from a stale
session/search generation.

#### Scenario: F3 search lands and highlights through core
- **WHEN** the F3 viewer opens search, submits a needle, and core lands a match
- **THEN** the shared preview requests the target's bounded window, scrolls to the exact line, and marks the matching text

#### Scenario: Previous and next use the shared command path
- **WHEN** the user activates next or previous from either search surface
- **THEN** the desktop dispatches the corresponding registered command and presents only the landed core result

#### Scenario: Goto-line lands once
- **WHEN** a valid one-based line is submitted through Ctrl+G
- **THEN** the target preview consumes the new navigation revision once, scrolls to that line, and does not enter a request loop

#### Scenario: Search failure retains the last good window
- **WHEN** a background provider failure settles after content was already visible
- **THEN** the viewer shows the typed failure while retaining and marking the prior window stale rather than blanking it

### Requirement: Viewer search shortcuts preserve each surface's focus contract

While F3 is modal, Ctrl+F SHALL open and focus search. While quick view is
enabled, Ctrl+Shift+F SHALL dispatch `view.quick_search_open` and focus search
only after success; Ctrl+F SHALL continue to focus the active pane filter.
Ctrl+G SHALL open goto-line on both surfaces. Within search, Enter SHALL move
next, Shift+Enter previous, and Esc SHALL close search and restore focus to the
F3 scroller or active pane as appropriate. The search bar's `Wrap around`
checkbox (on by default, per session) SHALL make next/previous continue from
the start/end of the file; it is independent of the toolbar's line-wrap
toggle.

#### Scenario: Quick-view Ctrl+F still filters the pane
- **WHEN** quick view is visible and Ctrl+F is pressed
- **THEN** the active pane's filter receives focus and quick-view search stays closed

#### Scenario: Quick-view search entry is keyboard complete
- **WHEN** Ctrl+Shift+F succeeds, the user types a needle, presses Enter, then Esc
- **THEN** search starts through core, the landed match is shown, and focus returns to the active pane

#### Scenario: Quick-view retarget keeps draft but does not auto-scan
- **WHEN** the active pane cursor moves to another file while quick-view search is open
- **THEN** the typed needle and Match case choice remain, the old result clears, and no new scan starts until the user requests one

### Requirement: Document types present an info card instead of a hex dump

The preview surface SHALL present an info card — document type label, file
name, and size — instead of hex rows when a view answer reports a detected
document kind and the session's mode was auto-resolved, in both the F3
viewer and quick view. The card SHALL offer an "Open in system viewer"
action that dispatches `file.open_system` for the viewed path, and the card
SHALL NOT trigger any additional content reads beyond the session's normal
open. Explicitly setting hex mode SHALL still show the hex dump for the
same file.

#### Scenario: PDF shows the card with a working open action

- **WHEN** quick view targets a `.pdf` file
- **THEN** the preview shows a document card naming the PDF type and size
  with an "Open in system viewer" action wired to `file.open_system`, and
  no hex rows

#### Scenario: Explicit hex still wins

- **WHEN** a document-kind file is open and `view.set_mode` selects hex
- **THEN** the preview shows hex rows for that file

### Requirement: Desktop viewer renders regex search, Markdown prose, CSV tables, and PDF pages
The desktop F3 viewer and `Ctrl+Q` Quick View SHALL provide a regex toggle in the search bar, a Markdown prose renderer built from typed core blocks (never unescaped HTML), a virtualized CSV/TSV table grid, a continuously scrolling PDF viewport with page controls, and one-key switching back to raw Text or Hex.

#### Scenario: Switching between rendered Markdown and raw Text preserves viewer session
- **WHEN** the user views `README.md` in desktop F3 viewer and toggles from Rendered to Text mode
- **THEN** the viewer displays the raw Markdown source with line numbers and search continues working seamlessly

#### Scenario: PDF scrolling and page controls share a bounded viewport
- **WHEN** the user scrolls forward or backward through a PDF or jumps to a page number
- **THEN** the page indicator follows the visible page and Previous, Next, and Go continue to work
- **AND** only the visible page and its immediate neighbors have page slots and cached rasters, with the visible page rendered first

### Requirement: Desktop viewer styles expanded syntax kinds and renders formatted developer previews

The desktop F3 viewer and `Ctrl+Q` Quick View SHALL style every core-reported
syntax span kind (`keyword`, `comment`, `string`, `number`, `key`, `type`, and
`operator`) using semantic CSS theme tokens in every shipped theme (dark, light,
system, and Night Quickthorn).

In `Preview` (`Auto`) mode, the shared preview surface SHALL render core's
structured key-value preview for `.env`/INI/properties files (with clear visual
separation between section/comment headings, keys, and typed values) and core's
bounded pretty-printed preview for JSON/JSONC and XML files (with syntax span
styling). When core reports a `raw-text` fallback reason, the surface SHALL show
a quiet fallback notice and display the syntax-highlighted raw `Text` view.
Switching to `Text` or `Hex` SHALL always display the raw unmodified file.

#### Scenario: Dotenv renders structured preview in Auto and highlighted raw lines in Text
- **WHEN** the user views `.env` in Quick View or F3 in `Preview` mode and then
  switches to `Text` mode
- **THEN** `Preview` displays the structured key-value sections/entries with
  unmasked values, and `Text` displays the raw lines with `key`, `operator`,
  `comment`, `string`, `number`, and `keyword` token styling

#### Scenario: Expanded syntax tokens are themed across all desktop themes
- **WHEN** a developer file emitting `key`, `type`, and `operator` spans is
  rendered under dark, light, system, or Night Quickthorn themes
- **THEN** each span kind resolves to a defined theme token with legible contrast
  rather than falling back to unstyled text

#### Scenario: Oversized JSON falls back to highlighted Text with a notice
- **WHEN** the user opens a `.json` file whose formatted preview returns a
  `raw-text` fallback reason
- **THEN** the viewer displays the fallback notice and renders the syntax-
  highlighted streaming `Text` window without crashing or blanking
