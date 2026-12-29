# `quickthorn-desktop`

Quickthorn's desktop shell: a Tauri window over the headless core.

## What it is

A dual-pane navigator that also attaches one operation engine at open, so
`file.*` and job commands reach the same `quickthorn-api` path as navigation. Queue
progress strip, conflict card, and name prompts land in later Phase 3B task
groups; until then jobs still run — they are just not yet drawn in the UI.

## Running it

```bash
# once, and whenever the frontend changes
cd apps/quickthorn-desktop/frontend && npm ci && npm run build

# then, from the repo root
cargo run -p quickthorn-desktop -- /some/directory     # defaults to the working directory
```

`cargo build` works **without** Node: `build.rs` writes a placeholder page
when `frontend/dist` is missing, so a contributor working on `quickthorn-vfs` never
has to install a JavaScript toolchain. The placeholder is an error page
telling you what to run — if you see it, the frontend was not built.

## Layout

| Path | Role |
| ---- | ---- |
| `src/state.rs` | the one `Workspace`, queue attach, and the lock around it |
| `src/queue_dir.rs` | durable queue path (`QUICKTHORN_QUEUE_DIR` / platform default) |
| `src/hotlist_file.rs` | durable directory-hotlist path (`QUICKTHORN_HOTLIST_FILE` / platform default) |
| `src/saved_searches_file.rs` | saved find searches path (`QUICKTHORN_SAVED_SEARCHES_FILE` / platform default) |
| `src/bridge.rs` | the only place the renderer meets the core — forwards, never decides |
| `src/events.rs` | pumping core's invalidation events to the webview |
| `src/webkit.rs` | the Linux blank-window workaround |
| `capabilities/` | what the window is permitted to ask of the shell |
| `frontend/` | the SolidJS app; its API types are **generated** from `quickthorn-api`'s schema snapshot |

## Two things that will bite you

**The window renders nothing on Linux.** WebKitGTK can come up with the
process alive, no error, and no window ever mapped. The shell sets
`WEBKIT_DISABLE_DMABUF_RENDERER=1` at startup to avoid it (and says so on
stderr). If you set that variable yourself, the shell leaves your value alone.

**The frontend's types are generated, not written.** They come from
`crates/quickthorn-api/src/snapshots/…​.snap` on every build. If the Rust API
changes without the snapshot being updated, `cargo test` fails first; if the
snapshot changes, the frontend stops compiling until it agrees. Do not
hand-edit `frontend/src/generated/`.
