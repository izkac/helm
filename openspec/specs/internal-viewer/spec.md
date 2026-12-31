# internal-viewer Specification

## Purpose
Streaming F3 internal viewer (text/hex/image-meta) over VFS ReadHandle.

## Requirements

### Requirement: Viewer opens any readable VFS path without full-file load
The system SHALL provide a ViewerSession that opens a caller-supplied file
`VPath` via `VfsProvider::metadata` and `VfsProvider::read`. All product-path
reads MUST use incremental `ReadHandle::read` with bounded buffers. The viewer
MUST NOT load an entire file into memory via `read_to_end` (or equivalent) on
the product path. Opening a directory or unreadable path MUST return a typed
error.

#### Scenario: Open small text file
- **WHEN** `view.open` targets a readable regular file with UTF-8 text
- **THEN** a viewer session is active and a window query returns text rows

#### Scenario: Large file uses bounded buffers
- **WHEN** the viewer opens a multi-gigabyte FakeVfs declared-size file
- **THEN** window queries succeed while only bounded chunk/window buffers are
  allocated (verified by unit test / code contract, not wall-clock)

#### Scenario: Directory open is refused
- **WHEN** `view.open` targets a directory
- **THEN** a typed error is returned and no session remains active

### Requirement: Text mode is windowed with encoding detection

Text mode SHALL expose a bounded window of lines addressed by offset/length.
Encoding detection MUST be at least: BOM-aware UTF-8 when valid, otherwise
lossy UTF-8, and the session MUST report which encoding was used. Jumping to a
previously indexed region MAY re-open the path and skip to a stored byte
offset; requesting past the indexed prefix MUST continue scanning forward.

A text window answer SHALL additionally report the byte position of the
window's first line within the file, so a consumer can present an honest
position (e.g. a percentage over the known file size), and SHALL report how
many lines the session has indexed so far together with whether indexing is
exhausted, so a consumer can size a scroll surface over the indexed prefix.
Each forward scan MUST index every line in the bytes it read, so a consumer
that only asks up to the indexed prefix advances by whole read chunks and
reaches the end of the file.

#### Scenario: Reading at the indexed edge reaches the end
- **WHEN** a consumer repeatedly requests the window that ends at the last
  indexed line of a multi-thousand-line file
- **THEN** each answer extends the index by the lines in the next read chunk,
  until indexing is exhausted and the last line is returned

#### Scenario: UTF-8 text window
- **WHEN** a UTF-8 file is opened in text mode and a window is queried
- **THEN** the returned rows contain the expected line text and encoding is
  reported as UTF-8 (or equivalent)

#### Scenario: Invalid UTF-8 uses lossy fallback
- **WHEN** a file contains non-UTF-8 bytes and is opened in text mode
- **THEN** the session reports lossy UTF-8 (or equivalent) and still returns a
  window without panicking

#### Scenario: Window pages lines
- **WHEN** more lines exist than the requested window length
- **THEN** `query_window(0, n)` returns at most `n` lines

#### Scenario: Window reports its byte position
- **WHEN** a text window is queried at a non-zero line offset
- **THEN** the answer reports the byte position of the window's first line,
  consistent with the bytes preceding it in the file

#### Scenario: Indexed-prefix extent is reported
- **WHEN** a text window is queried before the file is fully indexed
- **THEN** the answer reports the indexed line count so far and that
  indexing is not exhausted; after the last line is reached, a subsequent
  answer reports exhausted

### Requirement: Hex mode exposes byte windows

Hex mode SHALL present a bounded window of hex dump rows (offset, hex bytes,
ASCII gutter) over the file bytes without loading the entire file. A hex
window answer SHALL report the byte position of its first row (its byte
offset), so position presentation needs no client-side inference.

#### Scenario: Hex window at offset
- **WHEN** a file is opened in hex mode and a window is queried at a byte/row
  offset
- **THEN** the rows reflect the file bytes at that region

#### Scenario: Hex window reports its byte position
- **WHEN** a hex window is queried at a non-zero row offset
- **THEN** the answer's reported byte position equals the first row's offset

### Requirement: Image mode reports type and dimensions
Image mode SHALL detect common image formats via magic bytes (at least PNG and
JPEG; GIF/WebP when practical) and report format and pixel dimensions when
headers allow. Full decode polish is not required. For files at or under a
documented small-size threshold, the query MAY include raw preview bytes;
larger files MUST be metadata-only on the product path.

#### Scenario: PNG dimensions
- **WHEN** a minimal PNG fixture is opened in image (or auto) mode
- **THEN** the viewer reports PNG (or equivalent) and correct width/height

#### Scenario: Large image is metadata-only
- **WHEN** an image larger than the preview threshold is opened
- **THEN** format/dimensions are available and the product path does not
  require loading the entire image into a preview buffer

### Requirement: Best-effort syntax spans on text windows

The system SHALL provide best-effort syntax highlight spans (`start`/`end`/`kind`)
for a documented set of developer text file types, derived from window-local lexical
rules applied strictly to the current text window without full-file scanning.

File-type detection SHALL inspect the full filename, compound extensions, and —
when the filename has no recognized pattern — an optional leading shebang line read
during normal open, rather than only the substring after the last dot. The
documented set SHALL include at least:

- **Exact filenames and compound patterns**: `.env`, `.env.*`, `*.env`,
  `Dockerfile`, `Dockerfile.*`, `Makefile`, `GNUmakefile`, `Justfile`,
  `CMakeLists.txt`, `Cargo.lock`, `.gitignore`, `.dockerignore`, `.editorconfig`,
  `.npmrc`, and `CODEOWNERS`.
- **Config and data extensions**: `ini`, `cfg`, `conf`, `properties`, `toml`,
  `yaml`, `yml`, `json`, `jsonc`, `json5`, `jsonl`, `ndjson`, `xml`, `svg`,
  `plist`, `csv`, `tsv`, `md`, and `markdown`.
- **Web and UI extensions**: `js`, `mjs`, `cjs`, `jsx`, `ts`, `mts`, `cts`, `tsx`,
  `html`, `htm`, `css`, `scss`, `sass`, `less`, `vue`, `svelte`, `graphql`, and
  `gql`.
- **Systems and backend extensions**: `rs`, `py`, `pyi`, `go`, `c`, `h`, `cpp`,
  `hpp`, `cc`, `cxx`, `cs`, `java`, `kt`, `kts`, `swift`, `rb`, `php`, `lua`,
  `zig`, `sql`, and `proto`.
- **Shell, infrastructure, diff, and log extensions**: `sh`, `bash`, `zsh`,
  `fish`, `ps1`, `psm1`, `psd1`, `bat`, `cmd`, `tf`, `tfvars`, `hcl`, `nix`,
  `diff`, `patch`, and `log`.

Span kinds SHALL include at least `keyword`, `comment`, `string`, `number`,
`key`, `type`, and `operator`. Single-quoted and double-quoted strings SHALL be
supported where the format allows them, and `#` comments SHALL NOT mis-tag
fragments inside quoted strings, URLs, or hex colors. Missing or unknown file
types MUST still return plain text rows without error; spans MAY be omitted for
those files.

#### Scenario: Known extension may include spans
- **WHEN** a `.rs` (or other supported) file window is queried
- **THEN** the result MAY include spans and MUST include the underlying text

#### Scenario: Unknown extension stays plain
- **WHEN** an unsupported extension is viewed as text
- **THEN** rows are returned without requiring spans

#### Scenario: Numeric literals carry the number kind
- **WHEN** a supported-language window containing numeric literals is
  queried
- **THEN** those literals are covered by spans of the `number` kind

#### Scenario: A newly supported extension highlights
- **WHEN** a `.go` (or other newly documented) file window is queried
- **THEN** its keywords, comments, and strings are covered by spans of the
  matching kinds

#### Scenario: Dotenv and compound config filenames highlight with key and operator spans
- **WHEN** a `.env`, `.env.example`, or `env.production.example` window containing
  `# comment`, `PORT=4000`, `REQUIRE_EMAIL_VERIFICATION=true`, and
  `MONGO_URI=mongodb://127.0.0.1:27017/app` is queried
- **THEN** `# comment` is covered by a `comment` span, variable names are covered
  by `key` spans, `=` is covered by an `operator` span, `4000` by `number`,
  `true` by `keyword`, and `#` inside a quoted value or URL fragment is not
  mis-tagged as a comment

#### Scenario: Extensionless developer files and shebang scripts highlight
- **WHEN** `Dockerfile`, `Makefile`, or an extensionless script starting with
  `#!/usr/bin/env python3` is viewed as text
- **THEN** the file is matched to its language rules and returns syntax spans for
  its visible window

#### Scenario: Logs and diffs highlight without full-file loading
- **WHEN** a `.log` file containing timestamps and `ERROR`/`WARN`/`INFO` lines or
  a `.diff` file containing `@@`, `+`, and `-` lines is viewed at any window
  offset
- **THEN** only the requested window is scanned and severity/hunk/diff markers
  receive syntax spans

### Requirement: Mode switching and close
The system SHALL support switching an open session among text, hex, and image
modes when applicable, and closing the session to release the handle. Auto
open MUST prefer image when magic matches, otherwise text — or hex when the
binary heuristic applies: the leading sample contains a NUL byte, or at least
one byte in ten is a C0 control other than tab, LF, FF, CR and ESC (or DEL).

#### Scenario: Auto opens a byte ramp as hex
- **WHEN** auto open runs on a file holding bytes `0x00..0xFF` (a single NUL)
- **THEN** the session resolves to hex mode

#### Scenario: Set mode to hex
- **WHEN** `view.set_mode` selects hex on an open session
- **THEN** subsequent window queries return hex rows

#### Scenario: Close clears session
- **WHEN** `view.close` runs
- **THEN** further viewer window queries fail or report no active viewer

### Requirement: quickthorn-cli drives viewer end-to-end
`quickthorn-cli` SHALL expose a viewer product path (dedicated `view` / `viewer`
subcommand and/or workspace `exec view.*`) that opens a path and prints or
queries a bounded window (text, hex, or image meta). A fixture-backed e2e
script MUST prove text windowing, hex mode, image meta, and large-file
bounded-buffer behaviour (FakeVfs or equivalent).

#### Scenario: CLI text view
- **WHEN** `quickthorn-cli view` runs on a text fixture
- **THEN** expected line content appears in domain output / window query

#### Scenario: CLI hex view
- **WHEN** view runs with hex mode on a binary fixture
- **THEN** hex dump rows reflecting those bytes are available

#### Scenario: CLI image meta
- **WHEN** view runs on a PNG fixture
- **THEN** format and dimensions are reported

### Requirement: Workspace may hold a quick-view ViewerSession beside F3
The workspace SHALL allow an optional quick-view `ViewerSession` in addition
to the F3 internal viewer session. The quick-view session MUST use the same
streaming / bounded-buffer contract as the F3 viewer. The F3 session
lifecycle (`view.open` replaces prior F3 session; `view.close` clears F3)
MUST NOT clear the quick-view session, and vice versa.

#### Scenario: Two sessions coexist
- **WHEN** an F3 viewer session is open and quick view is enabled with a
  previewable cursor file
- **THEN** both sessions are independently queryable

#### Scenario: Closing F3 leaves quick view
- **WHEN** `view.close` runs while quick view is enabled
- **THEN** the quick-view session remains available for query

### Requirement: The viewer opens at the configured default mode

When `view.open` is dispatched without an explicit mode, the viewer SHALL open
in the configured default mode. An explicit mode on the command SHALL always
win over the configuration, so a caller that asks for hex gets hex regardless
of the setting.

The configurable set is `auto`, `text`, and `hex`. Image is a detection
outcome rather than a preference, so it is not a configurable default.

#### Scenario: The configured mode applies when none is supplied

- **WHEN** the default mode is configured as hex and `view.open` is dispatched
  with no mode
- **THEN** the session opens in hex mode

#### Scenario: An explicit mode wins over the configuration

- **WHEN** the default mode is configured as hex and `view.open` is dispatched
  asking for text
- **THEN** the session opens in text mode

#### Scenario: Absent configuration keeps automatic detection

- **WHEN** no default mode is configured and `view.open` is dispatched with no
  mode
- **THEN** the session resolves its mode by detection, as it did before this
  change

#### Scenario: Mode switching is unaffected

- **WHEN** a session opened at the configured default is switched to another
  mode
- **THEN** the switch takes effect for that session and the configured default
  is unchanged

### Requirement: Text viewer search is bounded, cancellable, and session-owned

Each F3 and quick-view `ViewerSession` SHALL support a single-line, non-empty
literal text search with optional exact-case matching. Search MUST run outside
the serialized command path, MUST use bounded `ReadHandle::read` buffers, MUST
NOT retain every match or load the full file, and MUST expose searching,
found, not-found, and failed states with byte progress. Starting replacement
work, switching mode, closing the session, or retargeting quick view SHALL
cancel the superseded generation, whose result MUST NOT become current.

Case-insensitive matching SHALL fold ASCII letters and otherwise compare UTF-8
bytes exactly, consistent with find-content matching. Search in hex or image
mode and needles containing a line break SHALL fail with a typed reason without
discarding the last good viewer window.

#### Scenario: Match crosses a read boundary
- **WHEN** a text needle starts in one bounded read chunk and ends in the next
- **THEN** search finds its absolute byte range and line without any read buffer exceeding the configured chunk size

#### Scenario: Huge no-match scan stays responsive and bounded
- **WHEN** a search scans a huge declared text file that does not contain the needle
- **THEN** the command returns after starting cancellable work, progress advances through bounded reads, and the session settles as not found without storing the file

#### Scenario: Superseded quick-view search cannot land
- **WHEN** quick view starts searching file A and the pane cursor retargets quick view to file B before A settles
- **THEN** A's worker is cancelled and no result or highlight from A is reported by B's session

#### Scenario: Unsupported mode is typed
- **WHEN** search is requested while the targeted viewer session is in hex or image mode
- **THEN** the command returns a typed unsupported-viewer-search-mode error and the held window remains usable

### Requirement: Viewer match navigation retains one candidate and wraps honestly

The viewer SHALL navigate to the next or previous literal match relative to
the active match or supplied anchor line. Forward and backward navigation SHALL
wrap at most once across a file boundary, SHALL report whether the landed match
wrapped, and SHALL retain at most the current candidate rather than an
unbounded match list. Overlapping matches SHALL remain reachable by advancing
at least one byte from the active match start.

#### Scenario: Next match advances and wraps
- **WHEN** next is requested repeatedly for a file with distinct matches before and after the anchor
- **THEN** matches land in forward byte order and the first match is reached after one reported wrap from the last

#### Scenario: Previous match retains only the predecessor
- **WHEN** previous is requested from a later match
- **THEN** the worker may scan from the start but retains and lands only the last eligible preceding match

#### Scenario: No match is not a failure
- **WHEN** a complete bounded scan finds no occurrence
- **THEN** search settles as not found with no active match and no provider error

### Requirement: Viewer goto-line is one-based and target-aware

The system SHALL provide a registered goto-line behavior for either the F3 or
quick-view text session. Callers SHALL provide a one-based line number. Core
SHALL use the existing bounded sparse text index to prove and publish the
zero-based target line with a monotonic navigation revision. A line beyond EOF
MUST settle as a typed out-of-range result rather than silently clamping.

#### Scenario: Goto a valid deep line
- **WHEN** goto-line names a valid line beyond the currently indexed prefix
- **THEN** bounded indexing reaches that line and the target session reports a new navigation revision for exactly that line

#### Scenario: Goto beyond EOF is refused
- **WHEN** goto-line names a line after the file's final line
- **THEN** core reports a typed out-of-range error and does not publish the requested line as current

#### Scenario: Quick-view target does not move F3
- **WHEN** goto-line targets quick view while an independent F3 viewer is open
- **THEN** only quick view's navigation state changes

### Requirement: View answers report a detected document kind

The viewer SHALL detect, from a curated extension list (at least: pdf, doc,
docx, xls, xlsx, ppt, pptx, odt, ods, odp, epub), that an opened path is a
known system-document format, and view answers (both the F3 view and
quick-view queries) SHALL report the detected kind as a stable identifier
alongside the existing fields. Detection SHALL NOT read file content beyond
the session's normal open, SHALL NOT change mode resolution or the
configured-default-mode behavior, and paths outside the list SHALL report
no document kind.

#### Scenario: PDF answers carry the kind
- **WHEN** a `.pdf` file is opened via auto mode and a window is queried
- **THEN** the answer reports the pdf document kind and the session's mode
  remains what detection resolved

#### Scenario: Ordinary files report no kind
- **WHEN** a `.txt` file is opened and a window is queried
- **THEN** the answer reports no document kind

### Requirement: Viewer text search supports bounded regular expressions
`ViewerSession` text search SHALL accept `regex: bool` (default `false`) and `case_sensitive: bool`. When `regex = true`, Quickthorn SHALL compile the pattern with linear-time bounds (refusing invalid or over-limit patterns with a typed error before scanning), stream matches across chunks with cancellation support, and return match highlight ranges for the active text window.

#### Scenario: Regex search finds matching lines and rejects invalid syntax
- **WHEN** viewer search runs with `regex = true` and pattern `ERR-[0-9]{3}` over a text file
- **THEN** match navigation lands on each matching token and reports its line/column range
- **AND WHEN** viewer search runs with `regex = true` and pattern `[unclosed`
- **THEN** search fails with a typed invalid-regex error without modifying viewer position

### Requirement: Viewer provides safe bounded Markdown, CSV/TSV table, and PDF page previews
When viewing a readable file whose detected `DocumentKind` is Markdown, CSV/TSV, or PDF, `ViewerSession` SHALL expose a rich presentation alongside raw `Text` and `Hex` modes:
- **Markdown:** parsed into typed safe blocks up to a bounded byte cap with raw HTML/scripts stripped and no remote network fetches; oversized Markdown files fall back to streaming `Text` with a notice.
- **CSV/TSV:** streamed as bounded row/column windows with delimiter detection and no full-file load on large files.
- **PDF:** loaded one bounded page at a time with page count, page navigation (`next`/`prev`/`goto_page`), strict memory caps, and graceful fallback to document metadata on encrypted, corrupt, or unsupported files without panicking.

#### Scenario: Large CSV opens as a bounded table window
- **WHEN** `view.open` opens a multi-megabyte `.csv` file in table preview
- **THEN** only the requested row window is parsed and returned with detected columns, without loading the entire file into memory

#### Scenario: Markdown strips unsafe raw HTML
- **WHEN** `view.open` renders a `.md` file containing `<script>alert(1)</script>` and `# Heading`
- **THEN** the typed block output includes `Heading` and excludes executable script markup

#### Scenario: Corrupt PDF falls back without crashing
- **WHEN** `view.open` targets a truncated or encrypted `.pdf` fixture
- **THEN** Quickthorn reports a typed fallback notice and remains responsive with raw/hex inspection still available

### Requirement: Viewer provides bounded formatted previews for developer config and data files

When viewing a readable file whose detected format is a key-value configuration
file (`.env`, `.env.*`, `*.env`, `.ini`, `.cfg`, `.conf`, `.properties`,
`.editorconfig`), JSON / JSONC (`.json`, `.jsonc`), or XML (`.xml`),
`ViewerSession` SHALL expose a bounded formatted preview alongside raw `Text` and
`Hex` modes:

- **Key-value preview**: parses up to a documented byte and entry cap into
  ordered sections and entries (preserving comment headings, section headers such
  as `[section]`, keys, raw values shown unmasked by default, and lightweight
  value kinds such as boolean, number, url, quoted string, or empty).
- **Formatted text preview (JSON / JSONC and XML)**: pretty-prints valid input up
  to a documented byte, line, and nesting cap into bounded formatted text lines
  with syntax spans, so minified or single-line JSON/XML becomes readable without
  mutating the file.
- **Fallback**: files exceeding the size or complexity cap, containing invalid
  UTF-8, or failing to parse MUST NOT panic and SHALL return a typed raw-text
  fallback reason so callers can show highlighted raw `Text` with a quiet notice.
- **Source code untouched**: ordinary source code files (such as `.rs`, `.ts`,
  `.py`, `Dockerfile`, `.sh`, `.sql`) and `.jsonl`/`.ndjson` files SHALL NOT be
  reformatted by this preview; they present syntax-highlighted raw `Text` with
  original 1:1 line numbers.

#### Scenario: Dotenv file returns a structured key-value preview
- **WHEN** a `.env` file with `#` comment groups, `KEY=value` pairs, blank
  values, and quoted values is opened and its key-value preview is queried
- **THEN** the preview returns ordered groups/entries preserving comments, keys,
  unmasked values, and detected value kinds

#### Scenario: Minified JSON returns pretty-printed highlighted lines
- **WHEN** a single-line minified `.json` file within the preview cap is opened
  and its formatted preview is queried
- **THEN** the preview returns multi-line indented JSON lines with syntax spans
  covering keys, strings, numbers, and keywords

#### Scenario: Minified XML returns pretty-printed highlighted lines
- **WHEN** a single-line `.xml` file within the preview cap is opened and its
  formatted preview is queried
- **THEN** the preview returns indented XML lines with syntax spans and without
  resolving external entities or DTDs

#### Scenario: Oversized or malformed config/data file falls back cleanly
- **WHEN** a `.json`, `.xml`, or `.env` file exceeds the preview byte cap or
  contains invalid syntax
- **THEN** the preview query returns a typed `raw-text` fallback reason and raw
  `Text` and `Hex` window queries remain usable without error
