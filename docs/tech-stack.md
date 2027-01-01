# Quickthorn tech stack

> Canonical list of technology choices for Quickthorn. This file is the **current values**;
> the **rationale** for locking a choice (and any later direction change) is recorded as
> an ADR under [adr/](adr/) — see [decisions.md](decisions.md). Patch/minor bumps edit
> this file. Direction changes (swap a vendor, change a runtime, drop a layer) deserve a
> short ADR.
>
> Founding narrative and rejected alternatives: [ARCHITECTURE.md](ARCHITECTURE.md) §4.
> Workspace layout: [monorepo.md](monorepo.md).
>
> After any dependency change, rewrite the licence notices: see
> [packaging.md](packaging.md#third-party-notices).

---

## 1. Baseline

### Shared / workspace

| Layer | Choice | Pin / notes |
| ----- | ------ | ----------- |
| Language (core) | Rust | edition `2021`; toolchain `stable` (`rust-toolchain.toml`) |
| Build | Cargo workspace | root `Cargo.toml`; resolver `"2"` |
| Errors | `thiserror` | workspace dep |
| Serde | `serde` + `serde_json` | workspace; API types |
| JSON Schema | `schemars` | API schema / snapshots |
| Snapshots | `insta` | API and CLI output guards |
| Lint policy | Clippy workspace lints | deny `unwrap` / `expect` / `panic` in core crates; allowed in tests via `clippy.toml` |

### Core crates (`crates/`)

| Layer | Choice | Notes |
| ----- | ------ | ----- |
| Product logic | `quickthorn-core` | Session, commands, listing, keymaps, config |
| Favorites XML import | `quick-xml` 0.41 | Shared workspace pin for core's bounded Double Commander parser, platform WS-Discovery, and `quickthorn-vcs` SVN `--xml` status parsing; no DTD/external entity resolution |
| VFS | `quickthorn-vfs` | `VfsProvider` trait + providers |
| Operations | `quickthorn-ops` | Queue, progress, conflicts |
| OS integration | `quickthorn-platform` | Only crate allowed `#[cfg(target_os)]`; Windows Recycle Bin via the shell, Linux and macOS trash via [`trash`](https://crates.io/crates/trash) crate; LAN discovery stays behind `DiscoveryProbe` / `FakeDiscovery`: DNS-SD via [`mdns-sd`](https://crates.io/crates/mdns-sd) `=0.19.1`, plus bounded WS-Discovery parsed by direct [`quick-xml`](https://crates.io/crates/quick-xml) `0.41` with workspace `rand` request identifiers; no metadata fetch. Find uses the optional `NameIndex` port ([ADR-0166](adr/0166-use-os-name-indexers-as-an-optional-find-source.md)). Windows uses the `Win32_System_DataExchange` feature on the existing `windows` 0.61 crate. macOS calls `mdfind` and `mdutil` by absolute path. Linux calls `plocate` or the `locate` executable from `mlocate` by absolute path. No new crate. |
| Frontend API | `quickthorn-api` | Commands, queries, events — no internal crate deps |
| Managed folder timestamps | `chrono` 0.4.45 | RFC 3339 timestamps for the open lease format in `quickthorn-core`. Default features are off, with only `std` enabled. |
| Managed cleanup process probe | `quickthorn-platform::process_probe` | Linux procfs, macOS libproc through existing `libc`, and Windows process enumeration and read-only working-directory lookup through existing `windows-sys` 0.61. Added Windows features are `Wdk_System_Threading`, `Win32_System_Diagnostics_Debug`, `Win32_System_Kernel` and `Win32_System_LibraryLoader`. |
| Test harness | `quickthorn-testkit` | FakeVfs, fixtures (`toml`), fault injection |
| Windows Command Dock paths | `dunce` 1.0.5 | Converts ordinary drive paths to shell-friendly text when the Windows verbatim prefix can safely be removed. |
| Property tests | `proptest` | Where present (e.g. core, vfs) |
| Pattern matching | `regex` 1.13 and the basename wildcard matcher in `quickthorn-vfs::name` | Find regex patterns (ADR-0073) and opt-in single-line viewer search use compile and line limits in `quickthorn-core`. Find exclusions and transfer filters share the existing basename wildcard matcher. No new crate. |
| Literal text search | `memchr` 2 (MIT or Unlicense) | Finds fixed text in names and file contents with vector instructions. It was already in `Cargo.lock` through `regex`. See [ADR-0217](adr/0217-search-local-folders-natively-and-announce-hits.md). |
| Markdown preview | `pulldown-cmark` 0.13 (MIT) | CommonMark event parser with HTML output features disabled. Core keeps typed blocks and applies input, event, and nesting limits. |
| Delimited table preview | `csv-core` 0.1.13 (MIT option) | Incremental CSV parser with caller-owned buffers and configurable delimiter. Its sole parser dependency, `memchr`, is already in the workspace. |
| PDF page preview | `hayro` 0.9.0 (MIT or Apache-2.0) | Isolated CPU rendering with embedded fonts and CMaps, hard process memory caps, and bounded PNG output. See [ADR-0152](adr/0152-isolate-bounded-pdf-page-rendering.md). |
| Thumbnail decoding | [`image` 0.25.10 (MIT or Apache-2.0)](https://docs.rs/crate/image/0.25.10), PNG/JPEG/GIF/WebP/BMP/ICO/TIFF decoders only | Already in `Cargo.lock`. Decodes visible local images on two background threads with `Limits` (16384 px per side, 128 MiB allocation), a 50 MiB file cap and `catch_unwind`; output is re-encoded as a small PNG. See [ADR-0211](adr/0211-lazy-visible-window-enrichment-for-thumbnails-and-column-sets.md). |
| Rename image metadata | [`kamadak-exif` 0.6.2 (BSD-2-Clause)](https://docs.rs/crate/kamadak-exif/0.6.2) | Reads EXIF without decoding images. Core supplies a VFS header prefix of at most 256 KiB when the rename mask requests image fields. |
| Content digests | `blake3` 1.8 | Fixed-size local VFS mutation proofs, collision-safe private undo-backup names, favorites-import source/connection snapshot digests and exact favorite target guards |
| Split/combine checksums and transfer verification | `crc32fast` 1.5 + `sha2` 0.10 (direct deps on `quickthorn-ops`, already in `Cargo.lock`) | Pure-Rust streaming CRC-32 for TC-compatible `.crc` manifests. Split/combine `.sha256` manifests and staged transfer verification share the SHA-256 hasher in `quickthorn-ops`. No new crate. |
| Favorite state event nonces | Workspace `rand` 0.10 `SysRng` | Fallible secure OS entropy; recording drops an update on entropy failure |
| FS watching | `notify` | Debounced per-pane subscriptions |
| Archives | `zip`, `tar`/`flate2`, `sevenz-rust` `0.6.1`, `unrar` `0.5.8` (optional) | Behind VFS. Pack creates `.zip`, `.tar`, `.tar.gz`/`.tgz`, and `.7z`. The `sevenz-rust` default `compress` feature includes the pure-Rust LZMA2 encoder. The archive formats and encryption change adopts direct `lzma-rust2` 0.26.0, `zstd`, `bzip2`, and `zeroize`, enables `sevenz-rust/aes256`, and implements a bounded read-only ISO 9660/Joliet provider. See [ADR-0188](adr/0188-reuse-archive-codecs-and-own-bounded-iso-reads.md) and [ADR-0190](adr/0190-bound-xz-decoder-memory.md). The default-off `unrar` feature keeps RAR support isolated under R5. Unpack uses the existing native `unrar_sys` bindings to receive decoded chunks. Enable RAR support with `cargo build -p quickthorn-vfs --features unrar` or the `quickthorn-cli`/`quickthorn-core` `unrar` feature. |
| Remote | `russh` / `russh-sftp`, rustls 0.23, webpki-roots 1, reqwest 0.13, roxmltree 0.21 | [ADR-0194](adr/0194-isolate-ftp-and-webdav-transports.md) covers FTP and WebDAV. Test certificates use rcgen 0.14. |
| Update check | reqwest 0.13 in `quickthorn-core` | The same crate and features as WebDAV above. One request a day to GitHub at most; see [ADR-0228](adr/0228-quickthorn-says-when-a-newer-version-exists.md). |
| OS trash | Windows shell `SHGetKnownFolderItem` / `IShellItem2` / `IFileOperation` (`windows` 0.61), Quickthorn-owned freedesktop Trash 1.0 reader/writer on Linux, `trash` crate for Linux/macOS move-to-trash, Finder handoff on macOS | [ADR-0160](adr/0160-let-windows-request-consent-for-recycling.md), [ADR-0181](adr/0181-trash-browsing-session-route-platform-inventory.md). Windows Recycle Bin enumeration (`SHGetKnownFolderItem(FOLDERID_RecycleBinFolder)` → `BHID_EnumItems` / `IEnumShellItems` → `IShellItem2`) and recycle/restore/purge (`IFileOperation`) import `Win32_Foundation`, `Win32_System_Com`, `Win32_System_SystemServices`, and `Win32_UI_Shell` from the existing `windows` 0.61 crate (with `Win32_UI_Shell_PropertiesSystem`, `Win32_System_Com_StructuredStorage`, and `Win32_System_Variant` also enabled on `windows` 0.61 in `crates/quickthorn-platform/Cargo.toml`) plus `dunce`; no new crate. Linux Trash inventory/restore/purge is implemented directly in `quickthorn-platform` over freedesktop `.trashinfo` files (no extra crate). macOS does not enumerate Trash in-process and opens Finder via `SystemOpener`. |
| Unix filesystem capacity | `libc` 0.2 (via `quickthorn-platform`) | Native `statvfs`; total and caller-available bytes are cached with drive enumeration |
| Environment name identity | `quickthorn-platform::environment::names_equal` | Windows ordinal case-insensitive comparison through [`CompareStringOrdinal`](https://learn.microsoft.com/en-us/windows/win32/api/stringapiset/nf-stringapiset-comparestringordinal) (`Win32_Globalization` feature on the existing `windows` 0.61 crate); exact comparison on POSIX. Shared by input warnings and injected lookups, and exposed for resolution snapshots; no new crate. |
| Windows local Undo identity | `quickthorn-platform::fs_no_follow::node_info`, `quickthorn-platform::namespace_lock` | ADR-0150: volume serial + file ID, attributes and NTFS times from one attribute-only handle (`GetFileInformationByHandleEx`), and a `Local\` named mutex for the cross-process mutation lock (`Win32_System_Threading` feature on the existing `windows` 0.61 crate); no new crate. |
| OS SMB share controls | `quickthorn-platform::smb_network` | Explicit bounded OS browse/disconnect: Linux `gio`/`glib` 0.18 (the existing desktop OS stack), GLib/GIO development packages required for headless builds too, GTK credential dialogs injected by desktop; macOS normal `umount` (share enumeration is unsupported because `smbutil` text cannot prove exact share names); Windows NetShareEnum/WNet. No new SMB VFS provider or credential store. |
| Native desktop clipboard | GTK/GIO/GLib 0.18 on Linux; `clipboard-win` 5.4 on Windows; `objc2` 0.6 with AppKit/Foundation 0.3 on macOS | ADR-0096: bounded native file lists and text; Linux toolkit glue stays in desktop, portable codecs and Cut accounting in `quickthorn-platform`. No browser clipboard fallback for files. macOS retains consumed Cut payloads because AppKit has no atomic ownership-conditioned clear. |
| Native desktop drag | Existing GTK 0.18 on Linux; `windows`/`windows-core` 0.61 COM on Windows; macOS-only `drag` =2.1.1 with existing objc2/AppKit | Direct native destinations enforce exact file references and byte limits before IPC; Tauri's built-in file probes are disabled. Windows exports bounded CF_HDROP without canonicalization. All exports advertise Copy; source deletion belongs only to a queued Quickthorn move. |
| System Properties dialog | `quickthorn-platform::file_properties` | ADR-0097: Linux `org.freedesktop.FileManager1.ShowItemProperties` over the existing `gio`/`glib` 0.18 D-Bus client; Windows `SHObjectProperties` via `windows`/`windows-core` 0.61 (already in the lock from the drag work — a new dependency edge for `quickthorn-platform`, **no new third-party crate**); macOS Finder “Get Info” through `/usr/bin/osascript`, no extra crate. Availability is a bounded runtime probe (Linux guard 5 s: two bus questions at 2 s + 1 s grace; show guard 9 s), never a compile-time assumption. The `StartupId` activation token is minted in the desktop shell from GDK’s launch context (`gdkx11` 0.18, already in the lock via the drag stack) and stamped with the X server clock, because `quickthorn-platform` stays toolkit-free and carries the token rather than inventing one. Linux verified against a real desktop; Windows/macOS compile and are unit-tested only. |
| Credential store | `keyring` 3.6 (via `quickthorn-platform`) | Secret Service / Windows Credential Manager / macOS Keychain; FakeCredentialStore for tests |

### Apps

| App | Choice | Notes |
| --- | ------ | ----- |
| `apps/quickthorn-elevate` | One-shot Rust helper through `quickthorn-platform` | [ADR-0193](adr/0193-elevated-retry-uses-a-one-shot-digest-bound-helper.md). Reuses `blake3`, `rand`, `serde_json`, `libc` and Windows bindings. Adds `Win32_System_Pipes`, `Wdk_Storage_FileSystem`, `Wdk_Foundation`, `Win32_System_IO`, `Win32_System_WindowsProgramming`, `Win32_System_StationsAndDesktops` and `Win32_System_SystemServices` to `windows-sys`. No new third-party crate in the workspace. |
| `quickthorn-cli` | Rust + `clap` | Headless client; `dev-fixtures` feature wires `quickthorn-testkit` |
| `quickthorn-desktop` | **Tauri 2** + **SolidJS** + TypeScript | First shipping UI; CSS design tokens (no heavy UI kit) |
| Desktop icon encoding | `png` 0.18.1 (already in Cargo.lock) | Encode bounded native RGBA type icons as PNG data URLs for the webview; no file content reads |
| `quickthorn-tui` | **ratatui** | Second frontend; core in-process |
| Global allocator (apps) | `mimalloc` 0.1 (MIT, `default-features = false`) | [ADR-0198](adr/0198-mimalloc-global-allocator-for-shipping-apps.md). Pinned in workspace root and wired as `#[global_allocator]` only in `quickthorn-cli`, `quickthorn-desktop`, and `quickthorn-tui` binaries (never in core library crates) to eliminate multi-threaded heap lock contention. |

### Testing & CI

| Layer | Choice | Notes |
| ----- | ------ | ----- |
| Unit / integration | `cargo test` | Prefer FakeVfs via testkit |
| Optional test runner | `cargo-nextest` | Process per test, per-test times, JUnit (`--profile ci`); settings in `.config/nextest.toml`. `cargo test` stays canonical (ADR-0179) |
| Coverage | `cargo llvm-cov` | Gates: a floor per crate and system, in `.github/workflows/deep-checks.yml` |
| Benchmarks | Criterion + `quickthorn-cli` | Performance budgets (ARCHITECTURE §3) |
| UI e2e (Linux) | Playwright + real Tauri / WebKitGTK webview | In stack for desktop presentation smoke (`e2e-testing` + `npm run test:e2e`); not a mocked browser-only frontend. See `apps/quickthorn-desktop/frontend/e2e/README.md`. |
| Fuzz | `cargo-fuzz` | Archive zip/tar/7z list targets + corpus under `crates/quickthorn-vfs/fuzz/` (`zip_list`, `tar_list`, `sevenz_list`); CI replays corpus on Linux (stable). See `fuzz/README.md`. Rar fuzz stays feature-gated / optional. |
| Mutation | `cargo-mutants` | Run by hand; see [mutation-testing.md](mutation-testing.md) |

Pin policy: workspace `[workspace.dependencies]` for shared crates; path deps for
internal crates. Prefer versions already used in the workspace over introducing a
parallel stack.

---

## 2. Not in the stack

Explicitly **out** unless a future ADR adopts them. Don’t add them ad-hoc.

- **Electron** — permanent weight tax; Tauri is the desktop shell.
- **Qt / Flutter / Compose / egui / Iced** as the primary UI — rejected at founding.
- **Redux / Zustand / TanStack Query in the desktop app** — keep the UI thin; core owns
  session truth (SolidJS reactivity for view state only).
- **Unbounded listing payloads over IPC** — architectural prohibition, not a library.
- **`#[cfg(target_os)]` outside `quickthorn-platform`.**
- **Panicking APIs in `quickthorn-core` / `quickthorn-vfs` / `quickthorn-ops` production paths.**
- **Second package manager at repo root** without an ADR.

---

## 3. Known divergences

Workspaces or crates out of step with the baseline land here with a one-line action.

- `quickthorn-desktop` is the shipping GUI shell (Phase 2B / 3B). **`quickthorn-tui`** is wired
  (ratatui, crossterm, in-process core) as the Phase 3½ terminal frontend — see
  [running-quickthorn.md](running-quickthorn.md) §7.
- Coverage gates intentionally **exempt** empty UI shells (see CI workflow comments).

---

## 4. How to propose a change

1. **Patch/minor bump** of an existing crate — edit this file plus the relevant
   `Cargo.toml` / lockfile. No ADR needed.
2. **Major bump that touches the API or VFS contract** — short ADR + edit this file in
   the same change; update `insta` snapshots deliberately.
3. **Add or remove a layer** (new UI framework, new primary archive crate, swap desktop
   shell) — new ADR; on acceptance, add/remove the row here.

The lock means: the answer to "what should I use for X?" is this file. The answer to
"can I introduce Y?" is "record a decision first."

## Filesystem links

Windows junctions use the existing `windows` 0.61 features `Win32_System_IO`
and `Win32_System_Ioctl` for mount-point reparse data. Symbolic and hard links
use the Rust standard library. The provider owns platform errors and guarded
node removal.
