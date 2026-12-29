# Networking plan — discovery, connections, and remote-pane UX

- **Status**: Complete — Slices 1–8 shipped
- **Date**: 2026-08-31
- **Area**: `quickthorn-platform` discovery/drives · `quickthorn-core` locations/connections ·
  `quickthorn-desktop` drive menu + pane chrome
- **Related**: ADR-0032, ADR-0034, ADR-0036, ADR-0037, ADR-0038, ADR-0039,
  ADR-0040, ADR-0056, ADR-0076, ADR-0085, ADR-0086, ADR-0089, ADR-0090,
  ADR-0091 · [roadmap.md](roadmap.md) R12 ·
  [user-guide.md](user-guide.md) § Connections and network locations

This document records the shipped networking baseline. Slices 1–8 now ship:
visible discovery, truthful remote pane identity, cached
network availability, a live desktop discovery cache, broader DNS-SD plus bounded
WS-Discovery, OS-assisted SMB handoff, reconnect-before-restore under ADR-0091, and one
typed manual/discovered network-location setup surface. Server/share controls now add
explicit share browsing, separate per-share connection/disconnection, and opt-in saving.
Slice 7 originally reconnected saved SFTP before session restore, and missing remote
mounts fail closed instead of resolving through a same-shaped local path.

**September 8 workspace follow-on:** the [network redesign](../design/workspace-refresh/NETWORKING.md)
is now planned as [workspace-network-browser](../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md),
[workspace-network-connections](../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md)
and [workspace-network-recovery](../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md),
in that order after shell and operations. All three have proposal/design/specs/tasks;
**workspace-network-browser's implementation is complete as of 2026-09-13 (Linux
native loop green 11 passed / 0 failed, captured 2026-09-13T14:15:52.425Z;
goldens N01, N17, N19, N22; N02–N05 and scoped variants remain diagnostic;
Windows/macOS runtime not claimed; archived 2026-09-13 as ADR-0112)**;
**workspace-network-connections is archived 2026-09-14 (ADR-0113, ADR-0114;
Linux native loop green, 26 captures at both sizes, no golden accepted)**;
**workspace-network-recovery is implemented with native evidence recorded
2026-09-19** (Linux WebKitGTK, 4 passed, 18 captures, no golden accepted; N13 /
Waiting band / denied-folder are `nativeLimits`, covered by CLI/core — see
evidence README).
ADR-0115 (2026-09-19) supersedes ADR-0091; archived 2026-09-19. The [delivery plan](../design/workspace-refresh/PLAN.md)
tracks
the new navigation, setup and recovery experience.

**2026-09-19 restore amendment:** workspace-refresh recovery amends the
Slice 7 restore/fallback story recorded below. Local and catalogue tabs become
usable without waiting for remotes; a known remote that cannot open stays
Unavailable on that destination rather than falling back to the safe local root;
opted-in reconnects run through the attempt coordinator and a live remote listing
is published only after that provider is ready. Slices 1–8 remain shipped
history — they did reconnect-before-restore; this change amends that contract
rather than rewriting the slice table as if Slice 7 never shipped.

---

## 1. Where networking stands today

SFTP is a real in-app provider. SMB/NFS remains an OS mount concern. The desktop
Locations menu now joins those paths with continuous cached discovery without changing
who owns the mount.

### 1.1 SFTP — full in-app provider

| Piece | Location |
| ----- | -------- |
| Provider | `crates/quickthorn-vfs/src/sftp.rs` (~1150 lines) |
| Connect options / reconnect | `crates/quickthorn-vfs/src/sftp_conn.rs`, ADR-0036 (transparent reconnect + offset resume) |
| Credentials | OS keychain via `crates/quickthorn-platform/src/credentials.rs`, host-key TOFU — ADR-0037 |
| Saved hosts | `crates/quickthorn-core/src/connections.rs` → `<data_dir>/connections.toml`, ADR-0040 |
| Mount / unmount | `Workspace::connect_sftp` / `disconnect_location` in `crates/quickthorn-core/src/workspace/locations.rs` |
| Desktop UI | `AddNetworkLocationOverlay.tsx` for new manual/discovered setup; `ConnectionsOverlay.tsx` + `connections.ts` for saved-record management and connect |
| Test fixture | `crates/quickthorn-vfs/src/sftp_fixture.rs`, autorun harness `apps/quickthorn-desktop/src/connections_autorun.rs` |

A connected SFTP host becomes a `LocationKind::Remote` on the mount table and
browses through the normal pane, listing, and operation-queue path. The store
holds non-secret fields only; passwords never touch TOML.

### 1.2 SMB / NFS — assisted OS mounts only

ADR-0038 decided against an in-app SMB client for MVP: no GPL `libsmbclient`, no
0.x pure-Rust SMB crate in the default build. Instead `crates/quickthorn-platform/src/drives.rs`
enumerates what the OS already mounted — Linux `/proc/mounts` (including GVfs
`smb-share:` directories under `fuse.gvfsd-fuse`), macOS `mount(8)`,
Windows drive types and UNC roots — classifies network filesystems as
`VolumeKind::Network`, and Quickthorn lists them as `LocationKind::Network` opened
through `LocalProvider`.

Quickthorn can validate a server/share, browse shares through a separate OS service,
show the exact OS command, and **Connect and open** the canonical `smb://` URL.
Normal disconnect targets one eligible mount; it never forces or disconnects a server. Success is a
matching network Location (opened in the pane when one is given), not a claim that Quickthorn
mounted the share. The OS still authenticates and mounts; there is no in-app SMB client.

### 1.3 Discovery — headless and desktop

`crates/quickthorn-platform/src/discovery.rs` performs a bounded **one-shot** composite LAN
browse behind a portable `DiscoveryProbe` trait, with `FakeDiscovery` as the
socket-free CI path (ADR-0039 / ADR-0089). `LanDiscoveryProbe` runs DNS-SD and
WS-Discovery concurrently under one caller deadline. The desktop-owned workspace
worker repeats that unchanged composite; `quickthorn-cli discover` calls it once and exits.
DNS-SD browses SMB, SFTP, AFP, NFS, WebDAV, secure WebDAV, FTP, and device-info.
WS-Discovery accepts only related Microsoft Publication Services computer matches;
it does not fetch metadata.

`crates/quickthorn-core/src/locations.rs:185` maps a `DiscoveredService` into a
`DiscoveredLocationCandidate`. Per ADR-0039, **candidates are not Locations** —
discover never auto-registers anything.

The desktop starts one worker after injecting its discovery probe and keeps it for the
workspace lifetime. The worker publishes a bounded normalized cache, suppresses equal
snapshots, and debounces only `LocationsChanged` invalidations. Alt+F1/F2 renders
mounted and saved rows first, reads `Query::DiscoveredLocations`, and re-queries that
cache when an invalidation arrives. Opening the menu performs no network I/O.

Successful candidates from either backend remain visible beside typed partial browse errors. A
startup failure stays visible in desktop diagnostics, while per-browse failures appear
on the Discovered section. Discovery remains advisory: it never registers, mounts,
authenticates, saves, launches an external client, or reconnects a Location.

| Consumer | Path | Discovery contract |
| -------- | ---- | ------------------ |
| Desktop lifecycle | `apps/quickthorn-desktop/src/state.rs` | Starts one workspace worker after probe injection and reports startup failure |
| Desktop event bridge | `apps/quickthorn-desktop/src/bridge.rs`, `apps/quickthorn-desktop/frontend/src/events.ts` | Forwards `LocationsChanged { generation }` as an invalidation |
| Desktop Locations menu | `apps/quickthorn-desktop/frontend/src/overlays/locations.ts`, `LocationsOverlay.tsx` | Reads the cache on open and re-queries while open; never starts a browse |
| CLI | `apps/quickthorn-cli` `discover` | Performs one bounded browse and exits |

An SFTP candidate opens **Connect to server** with a suggested name, host,
and port prefilled; it does not fill credentials or save anything. An SMB candidate
opens its server share browser even when shares are mounted. Connected share rows
open their exact Location; other shares offer Connect. Actions includes eligible
disconnect and shortcut management. Manual share entry remains available.
AFP, NFS, and Publication Services
computers give OS-mount advice. WebDAV, secure WebDAV, and FTP say **Use external
client** and remain inert. Same-host device-info may improve a machine-like label but
never creates a row.

### 1.4 Where remote-ness shows in the UI

`crates/quickthorn-core/src/provider_identity.rs` projects the pane's provider into
`ProviderKind` + label + capacity. The desktop renders it as a small chip in the
pane header (`FilePanel.tsx:560`) with a per-kind Phosphor glyph
(`panel/paneLocations.ts`). The Alt+F1/F2 drive menu groups rows into
System / Local / Network / Remote / Connections, with server/share controls
composed by `NetworkPlaces.tsx`.

Network and SFTP chips now use a remote-family accent. Core labels a saved SFTP mount
with its nickname and a direct mount with `user@host` (including a non-default port),
including below nested remote paths. The frontend selects the accent from provider kind;
it does not compose remote identity.

---

## 2. Gaps

| # | Gap | Evidence |
| - | --- | -------- |
| G1 | Resolved across slices 1 and 4: Slice 1 added the desktop Discovered section; Slice 4 moved browsing to the continuous workspace worker/cache. | `LocationsOverlay.tsx`, `locations.ts`, `workspace/locations.rs` |
| G2 | Resolved in slice 2: SFTP pane chrome uses a saved nickname or direct server identity. | `provider_identity.rs`, `workspace/connections.rs` |
| G3 | Resolved in slice 3: cached drive inspection maps Network rows to Available, Unavailable, or Unknown. | `availability.rs`, `drives.rs` |
| G4 | Resolved in slice 2: Network/SFTP chips have remote-family accents. | `styles/base.css`, `FilePanel.tsx` |
| G5 | Resolved in slice 4: a workspace-owned worker keeps the bounded discovery cache live and invalidates open menus. | ADR-0086, `workspace/locations.rs` |
| G6 | Resolved in slice 5: eight DNS-SD types and bounded Publication Services WS-Discovery share one composite probe. | ADR-0089, `discovery.rs` |
| G7 | Resolved in Slice 7: reconnect saved SFTP Locations before session restore and refuse local resolution below reserved `/remote/sftp`. | ADR-0091, `openspec/changes/archive/2026-08-31-networking-auto-reconnect/` |

Slice 7 shipped that reconnect-before-restore contract. Startup was
best-effort: reconnect and remote-tab failures fell back to the safe local
root and were visible without exposing credentials. **2026-09-19:**
[workspace-network-recovery](../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md)
amends it: local and catalogue tabs become usable without waiting for remotes;
a known remote that cannot open stays Unavailable on that destination rather
than falling back to the safe local root; `/remote/sftp` still never resolves
through a same-shaped local directory. ADR-0115 supersedes ADR-0091; this
change is archived 2026-09-19. Continuous LAN discovery still is not connection status.

---

## 3. Automatic discovery — shipped composite and live loop

### 3.1 Shipped: wider DNS-SD browse (additive, no architecture change)

The existing probe now includes these service types, keeping the ADR-0039 rule that
candidates are never auto-registered:

| Service type | Yields |
| ------------ | ------ |
| `_smb._tcp` | SMB OS-mount hint with optional mounted-Location correlation |
| `_sftp-ssh._tcp` | Secret-free SFTP connection prefill |
| `_afpovertcp._tcp` | Apple file sharing |
| `_nfs._tcp` | NFS exports |
| `_webdav._tcp` | WebDAV endpoint (feeds roadmap R12) |
| `_webdavs._tcp` | Secure WebDAV endpoint (feeds roadmap R12) |
| `_ftp._tcp` | FTP hosts |
| `_device-info._tcp` | Model/vendor string for a human label ("Synology DS920+") |

Same trait, same `FakeDiscovery` fixture shape, same per-type partial-error
reporting — a dead type must never discard resolved services.

### 3.2 Shipped: bounded WS-Discovery for Publication Services computers

`WsDiscoveryProbe` sends one IPv4 local-link Publication Services `pub:Computer`
probe to `239.255.255.250:3702` behind the **same** `DiscoveryProbe` trait. It caps
datagrams at 32 KiB, accepts at most 128 related computer matches by the caller
deadline, and never fetches advertised metadata. The production composite runs it
beside DNS-SD under one timeout; one protocol failing does not blank the list.

Keeps the ADR-0039 boundary: multicast and `#[cfg(target_os)]` stay inside
`quickthorn-platform`.

### 3.3 Continuous browse — shipped (ADR-0086)

ADR-0086 supersedes ADR-0039's continuous-browse deferral. One desktop workspace
owns at most one background worker. It repeatedly calls the existing bounded
`browse(timeout)`, publishes at most 128 normalized candidates and 128 typed errors,
and increments a monotonic generation only when that snapshot changes. Equal
snapshots emit nothing; rapid changes update the cache immediately but collapse into
one trailing `LocationsChanged` event for the newest generation.

The event is an invalidation, not a result payload. Consumers recover by querying
`DiscoveredLocations`, so a missed event loses no state. Dropping the workspace stops
and joins the worker after at most its current bounded browse. `quickthorn-cli discover`
does not start the worker; it keeps its one-shot behavior.

### 3.4 How search works

One search box over a merged, ranked list — no separate "network search" mode.
Ranking is by source tier first, then substring match, extending
`filterLocationItems` (`overlays/locations.ts:51`):

1. **Saved connections** — nickname, host, username. The user typed these; they win.
2. **Mounted locations** — label, root path, UNC.
3. **Live discovered candidates** — instance name, host, `_device-info` model.
4. **Literal input** — typing `\\nas\media`, `sftp://user@host:2222/path`, or a bare
   IP synthesises a "connect to this" row.

**Never block the list on the network.** Saved and mounted rows render instantly;
cached discovered rows follow, and later snapshots update only the Discovered section.

---

## 4. Shipped UX and approved mount assistance

### 4.1 Where they are visible

The Alt+F1/F2 menu keeps servers and share shortcuts distinct. Choosing a server
opens its share browser; mounting Storage does not hide the server or its Public share.
Connected share rows open on click or Enter without a redundant Open caption.
Unconnected rows offer Connect, with other operations under Actions; Back returns to Places.
Cached discovery updates do not start a synchronous network scan.

### 4.2 Connecting from a discovered host

SFTP discovery prefills **Connect to server** with host, port, and a suggested name.
The user supplies the username and connects through the existing password/keychain and
host-key flow. Unknown keys require consent; changed keys are refused. Discovery itself
neither connects nor saves. SMB discovery opens the server share browser, which retains
known mounted/saved shares if enumeration fails or is unsupported.

### 4.3 Mounting a discovered SMB share

ADR-0038's boundary is worth keeping: Quickthorn consumes mounts, it does not own mount
privilege or policy. But "go mount it yourself" is a dead end inside a dialog.
ADR-0090 accepts this boundary for Slice 6:

- A pure platform planner validates an explicit host/share and returns the OS,
  canonical `smb://host/share` URL, exact copyable command text, and structured
  mount argv.
- **Copy command** copies that text; Quickthorn never executes the copyable string.
- **Connect and open** (no Preview click): on Linux desktop, GIO `mount_enclosing_volume`
  with GTK `MountOperation` so the OS credential dialog can appear (not “spawn
  `gio mount` so a dialog appears”). CLI `--open` spawns planner `gio mount`
  with inherited stdio. If a matching network Location is already listed, Quickthorn
  opens it and does not spawn. After the wait, a matching Location opens in the
  invoking pane; an opener error or missing Location is a typed failure with the
  pane unchanged. Preview/Copy may still show `gio mount` as the copyable command.
- **Connect at startup** for a flagged saved `kind=smb` row uses a silent short
  spawn of the planner argv (stdin discarded, no GTK dialog) so launch is not
  blocked on a password dialog. Quickthorn still does not claim it mounted the share.

Success is “a matching network Location is listed (and opened when a pane is
given),” not “the handler started.” This refines rather than reverses ADR-0038:
Quickthorn does not hold SMB credentials or mount privilege. Linux desktop connection
uses the GTK/GVfs dialog; CLI Open inherits a TTY; startup remount is a silent
short spawn.

### 4.4 Manual add is first-class and shipped

Locations has a visible **Connect to server** action opening one typed dialog with
an SFTP/SMB selector. Server or address accepts explicit URLs/UNC paths automatically;
bare hosts keep the protocol editable. Protocol switches preserve drafts. SFTP Port
and Starting folder live under Advanced, and OS command details are secondary.

Both protocols use **Connect and open** in the invoking pane. **Save this location**
defaults off; new saved names are generated and editable, and Connect at startup requires
saving. **Save only** stores non-secret fields without connecting or pane movement and
leaves the dialog open with **Saved. Not connected.** Editing a saved SMB shortcut restores
its exact nickname and startup flag; Name is read-only because save upserts by nickname.
The connection manager remains the place to edit, connect, disconnect, and delete saved
records too. SFTP retains keychain/password and host-key policies; SMB credentials stay OS-owned.

### Platform support and exact endpoint identity

A server, share, OS mount, and saved shortcut have separate identities and lifetimes.
Connection reuse requires authoritative complete host/share metadata from mount sources,
GVfs, or UNC. Labels, mount-folder names, substring matches, and guessed short-host/FQDN
aliases cannot authorize reuse. Unknown metadata leaves a Location openable but cannot
prove it is the requested share. Display addresses remain readable independently of OS URL escaping.

| Platform | Explicit share browsing | Normal selected-mount disconnect |
| -------- | ----------------------- | -------------------------------- |
| Linux | GIO with installed GVfs SMB backend and a suitable session; desktop injects GTK authentication | Exact GVfs share only; kernel/privileged mounts require OS tools |
| Windows | NetShareEnum through the OS network service | Exact mapped drive via WNet; device-less UNC is unsupported |
| macOS | Unsupported: `smbutil` text cannot prove unambiguous share names; use manual/known shares | Revalidated SMB mount via normal `umount` |

Browse requests bound time and result count. Unsupported, authentication, permission,
busy, cancellation, timeout, and changed-mount failures stay explicit; known shares remain
usable. Disconnect never forces or falls back to a broader server disconnect, and keeps
saved shortcuts. Removing a shortcut does not unmount. Linux `quickthorn-platform` now needs
GLib/GIO development libraries even for headless builds; GTK remains desktop-only
(see [running-quickthorn.md](running-quickthorn.md#1-build)).

### 4.5 Availability and reconnect-before-restore shipped

- Native drive enumeration now caches access inspection. A successful Network
  inspection projects **Available**, a deterministic access failure projects
  **Unavailable** while retaining the row and typed error, and absent or inconclusive
  evidence stays **Unknown**. Queries never probe the mount again.
- **Slice 7 (shipped, ADR-0091):** build the safe-root workspace, attach the
  existing connection and credential stores, reconnect enabled saved SFTP entries
  and remount flagged SMB rows via planner argv, then apply the session snapshot
  to that workspace. A saved `/remote/sftp` path may
  open only through a covering registered remote Location; otherwise it falls back
  visibly to the safe root and never to a same-shaped local directory.
- **2026-09-19 amendment:** `workspace-network-recovery` keeps the fail-closed
  `/remote/sftp` reservation and amends the restore/fallback story: local and
  catalogue tabs become usable without waiting for remotes; a known remote that
  cannot open stays Unavailable on that destination; opted-in reconnects run
  through the attempt coordinator; a live remote listing is published only after
  that provider is ready. ADR-0115 supersedes ADR-0091; archived 2026-09-19.

---

## 5. Shipped pane identity and later status work

The information is already correct; it is just quiet. Three changes, cheapest
first.

**5.1 Shipped: accent the provider chip for non-local panes.** Network and SFTP
share one remote-family accent; Local/System keep the muted treatment.

**5.2 Shipped: name the actual server.** Saved mounts use the connection nickname;
direct mounts use `user@host` and include a non-default port. Label stays core-owned.

**5.3 Tint the pane edge.** A 2px top border on the pane in the remote accent
colour reads peripherally, from across the room, in a way a chip does not. The
chip stays as the labelled explanation; the border is the ambient signal.

**5.4 Remote status line.** `- user@nas.local · SFTP · 12 ms`, amber during
reconnect, red on drop. `SftpProvider` already tracks reconnect state per
ADR-0036; none of it is surfaced today.

---

## 6. Proposed sequence

| Order | Slice | Size | Blocks on |
| ----- | ----- | ---- | --------- |
| 1 | Wire `locations.discover` into the drive menu (Discovered section, §4.1) | **Shipped** | — |
| 2 | Accent chip + real server name in pane chrome (§5.1, §5.2) | **Shipped** | — |
| 3 | Cached network-location availability (§4.5) | **Shipped** | — |
| 4 | Continuous browse + `LocationsChanged` events (§3.3) | **Shipped** | ADR-0086 |
| 5 | Extra service types + WS-Discovery probe (§3.1, §3.2) | **Shipped** | Slice 4 |
| 6 | OS-owned SMB preview/open handoff (§4.3) | **Shipped** | ADR-0090 |
| 7 | `auto_reconnect` before session restore (§4.5, ADR-0091) | **Shipped** | Nothing; interacts with slice 3 |
| 8 | Unified manual/discovered connection dialog (§4.4) | **Shipped** | Slices 1, 6 |

Slices 1–8 are shipped; the numbered networking plan is complete. Live
reconnect/status chrome remains later work and is not part of these slices.
**2026-09-19:** workspace-refresh recovery amends slice 7's restore/fallback
story (see §4.5) without reopening these slices.

---

## 7. Open decisions

1. **Battery policy for continuous browse.** The workspace-owned lifetime is decided;
   measured pause rules for battery or sleep remain a later policy choice.
2. **Do discovered candidates belong in the command palette**, or only in the
   drive menu? Palette inclusion makes them fuzzy-findable but risks
   network-latency rows in a surface expected to be instant.
3. **WebDAV provider**: Slice 5 is discovery-only. A future roadmap R12 step
   (cloud VFS via OpenDAL) could turn a `_webdav._tcp` hit into a provider that
   does not exist yet.
