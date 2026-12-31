# Playwright smoke (quickthorn-desktop)

Thin e2e against the **real** Tauri / WebKitGTK webview via
`tauri-plugin-playwright` (Cargo feature `e2e-testing`) and
`@srsholmes/tauri-playwright`.

## Prerequisites

| Tool | Notes |
| ---- | ----- |
| **Node** | `>=22 <23` (see parent `package.json` `engines`) |
| **npm** | used by this package (`npm ci`) |
| **Rust / cargo** | build `quickthorn-desktop` with `--features e2e-testing` |
| **DISPLAY** | a real X11/Wayland display, **or** `xvfb-run` on headless CI |
| **Playwright browsers** | Chromium for the test runner host (see below) |
| **Native drag fixtures** | Linux X11 (`DISPLAY`), `/usr/bin/python3`, `libX11`, `libXtst`, `xwininfo`, and `xprop`; ordinary smoke remains independent of these helpers |

`xvfb-run` is optional locally when `DISPLAY` is already set. CI (task 4.1)
should wrap the smoke under `xvfb-run`.

## One-time setup

```bash
cd apps/quickthorn-desktop/frontend
npm ci
npx playwright install chromium
# Linux CI / headless hosts may also need OS deps:
#   npx playwright install-deps chromium
```

Build the frontend assets (required — otherwise the webview shows
`quickthorn-frontend-not-built` and the smoke fails closed), then rebuild the
desktop binary so Tauri embeds the new `frontend/dist`:

```bash
npm run build
# from repo root — must rebuild after frontend changes (assets are baked in)
cargo build -p quickthorn-desktop --features e2e-testing --example e2e_drag_source --bin quickthorn-desktop
cargo build -p quickthorn-cli   # some tests read settings back through it
```

Use a debug build, as the nightly run does. A release build finishes a copy
before a test can pause or cancel it. `cargo test -p quickthorn-desktop` replaces
this binary with one the tests cannot drive, so build again after it.

## Run the smoke

```bash
cd apps/quickthorn-desktop/frontend
npm run test:e2e
# or:
npx playwright test -c e2e/playwright.config.ts
```

Optional: point at a prebuilt binary with `QUICKTHORN_DESKTOP_BIN=/path/to/quickthorn-desktop`.

The native Favorites specs save receipts in their temporary fixtures by default.
Set `QUICKTHORN_NATIVE_EVIDENCE` to write receipts to a specific directory and
`QUICKTHORN_NATIVE_RAW` to direct raw durable-identity receipts to a separate private
directory.

The smoke creates a temp fixture directory (≥3 files), isolates
`QUICKTHORN_SESSION_FILE` / `QUICKTHORN_QUEUE_DIR` / `QUICKTHORN_SETTINGS_FILE` /
`QUICKTHORN_HOTLIST_FILE` / `QUICKTHORN_SAVED_SEARCHES_FILE`, waits up to ~45s for `/tmp/quickthorn-playwright.sock`, attaches
in tauri mode, asserts dual panes + rows, presses Tab, and kills the process in
`afterAll`.

The drag and undo suites use real XTest mouse/key input through
`helpers/nativePointer.py`, restricted to the fixture process's own GTK window.
They do not synthesize HTML `DragEvent` objects. The helper keeps native mouse
ownership between begin/over/drop phases and releases it on test teardown.
Run those targets on X11 (or Xvfb); this harness does not claim native Windows
or macOS runtime coverage.

### External OS drops: the e2e-only GTK drag source

`pane-mouse-actions-drops.spec.ts` proves external drops with a real foreign X
client as the drag source: `apps/quickthorn-desktop/examples/e2e_drag_source.rs`, a
tiny GTK 3 window whose body offers its file arguments as `text/uri-list`
(percent-encoded `file://` URIs) with Copy and Move allowed, so Quickthorn picks the
effect. It never touches the files and prints JSON lines only (`pid`, `ready`
with its root geometry, `data-get`, `data-delete`, `failed`, and `end` with the
action the destination selected). It is a Cargo example, so the normal and
e2e desktop builds never compile it, and it is not in `tauri.conf.json` or any
bundle. Build it into the e2e target directory after the desktop binary:

```bash
cargo build -p quickthorn-desktop --release --example e2e_drag_source --target-dir target-e2e
```

`helpers/externalDragSource.ts` starts it (`QUICKTHORN_E2E_DRAG_SOURCE_BIN` selects
the binary). `nativeExternalDragInput` (`phase: "external"` in
`nativePointer.py`) finds its window by PID, presses inside it, carries the
drag across the root window into Quickthorn and keeps the button down; the usual
`over`/`drop`/`end` phases finish the gesture.

Run it on an isolated X display, never the desktop you are using, and give the
run a private session bus with no service directory so nothing (for example a
file manager) is auto-started on your real display:

```bash
Xephyr :94 -screen 1600x1000 -ac -br -noreset &
DISPLAY=:94 metacity --replace --sm-disable &
cd apps/quickthorn-desktop/frontend
DISPLAY=:94 GDK_BACKEND=x11 NO_AT_BRIDGE=1 \
  QUICKTHORN_DESKTOP_BIN=$PWD/../../../target-e2e/release/quickthorn-desktop \
  QUICKTHORN_E2E_DRAG_SOURCE_BIN=$PWD/../../../target-e2e/release/examples/e2e_drag_source \
  dbus-run-session --config-file=e2e/helpers/isolated-session-bus.conf -- \
  npx playwright test -c e2e/playwright.config.ts e2e/pane-mouse-actions-drops.spec.ts --reporter=line
```

The V2-b release checks use the same exact binary with stronger isolated
fixtures. `v2-b-workflows.spec.ts` runs the complete pointer-driven and
keyboard-only daily workflows; `live-keymap-help.spec.ts` proves the full live
Palette/Help registry, real Settings rebind, routed entry points, suppression,
and focus restoration.

The network share acceptance uses the existing networking autorun fixture with
fake mount/disconnect services in the real native process. After the frontend
and `--features e2e-testing --release` build above, run from the repository root:

```bash
bash apps/quickthorn-desktop/frontend/e2e/run-network-share-controls.sh
```

The script refuses an existing Playwright socket. Each spec owns its process,
session, settings, saved connections, queue and temporary files; cleanup stops
only that process and removes only its fixture directory. No real NAS is used.
The new share test records a native screenshot and Connect/Actions bounding
boxes under Playwright's test results, and checks native listing markers.
For a deliberate failure check, set `QUICKTHORN_NETWORK_EXPECTED_MARKER=wrong-marker`
on the command; the default expected Storage marker is `storage-marker.txt`.
This optional test-only variable changes the expected evidence, never app state.
These checks prove fixture-backed product wiring, not live NAS authentication or native
OS enumeration/unmount support. Keyboard input uses synthetic handlers through the
shim; default browser Enter activation is not tested natively. Direct DOM clicks and
source/controller tests cover the action route.

## Deterministic visual comparison (workspace-visual-foundation)

`visual-reference-capture.spec.ts` is the deterministic visual harness: a
pinned 16-entry project + backup fixture (`helpers/visualFixture.ts`), pure
per-region comparison math (`helpers/visualDiff.ts`, unit-tested), and ffmpeg
PNG IO plus environment/binary verification (`helpers/visualCapture.ts`). It
calibrates color tolerances from repeated captures of the unchanged product,
proves a 4px-shifted region is rejected, and writes diagnostic (not
accepted-golden) baselines and evidence under
`design/workspace-refresh/evidence/workspace-visual-foundation/`. The binary
must be rebuilt after `npm run build`; the spec fails closed when the binary
does not embed the current hashed dist assets.

## Screenshot records (off by default)

`visual-*.spec.ts`, `identity-screenshots.spec.ts` and `operations-visual.spec.ts`
photograph one design step and compare it with that step's reference pictures.
They are records for a person to look at, not checks of today's app, so a normal
run and the nightly run leave them out. To run them:

```bash
QUICKTHORN_E2E_EVIDENCE=1 npx playwright test -c e2e/playwright.config.ts visual-
```

## Failure modes (no false green)

| Condition | Outcome |
| --------- | ------- |
| Socket never appears | clear timeout error (includes stderr if the process died) |
| Placeholder frontend | assertion fails on `quickthorn-frontend-not-built` |
| Empty panes | visibility / count assertions fail |
| Attach hang | Playwright + socket waits are bounded (~45–90s) |
