# Network locations redesign

The [approved desktop prototype](network-prototype.html) supersedes the earlier
screen layouts below. It shows the current Locations switcher, grouped Network
pane, address entry and saved location manager. Its example servers and
scenario buttons are for design review only.

September 8, 2026 · **Design reference; browser implementation started September 12, 2026. Mockups remain proposed.**
This extends workspace-refresh using its Daylight/Night identity. It preserves
the approved shell and settings references. The user requested a better network
model and mockups after supplying four screenshots of the running application.

Implementation artifacts are complete in three sequential OpenSpec changes:
[browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md),
[connections](../../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md)
and [recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md).
See [delivery and verification](#delivery-and-verification) for tasks and screen
ownership; shell and operations are archived and synced. Browser implementation is
archived 2026-09-13; connections is archived 2026-09-14 (ADR-0113, ADR-0114);
recovery is implemented with native evidence recorded 2026-09-19 (ADR-0115 accepted; archived 2026-09-19).

## Recommendation

Make network navigation feel like file navigation: use a small Locations switcher
for familiar destinations, a Network tab for exploration, and one connection
editor for manual entry and saved locations. Keep connection problems beside the
affected pane or location. A discovered server, its shares, a mounted location,
and a saved shortcut remain different objects even when one row represents them.

The operating mode is **Operate**: find the right destination, open it in the
intended pane, and keep working when another server fails. Keep native SMB
mounting and Quickthorn's SFTP provider. A new SMB implementation would not resolve the
navigation and lifecycle problems shown here, and is outside this proposal.

## What the current implementation explains

| Evidence | Current behavior | Design consequence |
| --- | --- | --- |
| Supplied screenshots 1–2; `LocationsOverlay.tsx`, `NetworkPlaces.tsx` | Saved connections, server discovery, mounted shares, availability, capacity, and expanded actions compete inside a narrow chooser | Make the chooser a switcher; move exploration into a pane |
| Screenshot 4; `NetworkPlaces.tsx` `ShareRow` | Each share repeats its address, capacity, state and Actions button; opening actions increases row height | Compact fixed columns, one overflow menu, no row expansion or network capacity tracks |
| Screenshot 3; `AddNetworkLocationOverlay.tsx`, `addNetworkLocation.ts` | Typed setup exists, but address/protocol and saving/startup decisions are presented together | Address first, protocol-specific fields, separate connection and shortcut outcomes |
| `ConnectionsOverlay.tsx`, `connections.ts` | Another management surface combines a creation form, saved list and authentication/trust prompts | One editor reused by Add/Edit, a saved-list detail view, one active prompt step |
| `workspace/network_shares.rs`; `network-share-controls` spec | Core already distinguishes servers, exact shares, mounts and saved aliases, retains known shares on browse errors, and guards disconnect | Reuse these rules; do not rebuild identity or mount logic in TypeScript |
| `docs/networking-plan.md`; `connection-manager`, `remote-connect` specs | Discovery is cached/advisory; SFTP is native; SMB is OS-assisted; availability differs from mounted state | Use truthful state text and explicit capabilities across all frontends |

Source paths above are relative to `apps/quickthorn-desktop/frontend/src/overlays/`,
`crates/quickthorn-core/src/`, and `openspec/specs/` respectively. Existing behavior is
the baseline, not a claim that every desired state is available through today's
API. The supplied screenshots are problem evidence, not generation references.

## Surfaces and navigation

| Surface | Purpose | Opens from | Leaves by |
| --- | --- | --- | --- |
| Locations switcher | Jump to a known destination | Existing Locations command or Alt+F1/F2 | Enter opens in its captured pane; Escape returns focus |
| Network tab | Browse saved/connected endpoints and nearby services | Browse network in switcher or command palette | Open endpoint, Back, another tab, or close tab |
| Server share view | Browse one SMB server | Enter on a server | Enter connects/opens one share; Back returns to Network |
| Connect to server | Enter or correct an endpoint | Switcher, Network header, manual share entry | Connect and open; Save only when requested; Cancel |
| Saved locations | Edit shortcuts and startup policy | Manage saved in switcher or Network overflow | Explicit Save changes or Cancel |
| Connection prompt | Resolve one attempt's sign-in, trust or failure | Explicit attempt or user-selected recovery | Complete step or cancel attempt |
| Remote file pane | Ordinary files with remote identity | Successful connection and navigation | Normal file navigation, disconnect, or recovery |

**Network is a typed pane route, not a fake filesystem directory.** Opening
Browse network creates or focuses a Network tab in the invoking pane, preserving
its current file tab. Reuse an existing Network tab in that pane; do not keep
adding tabs. A server and then its connected share replace that tab's current
route; Back can return through share/server/catalogue history. A new-tab command
can preserve the browser explicitly. The other pane is unchanged.

File mutation commands are unavailable for catalogue rows. Enter, search,
context menu, Back, tab switching and location commands still work. Keep shortcut
labels in their usual positions, but disable file-only commands with a readable
reason. Do not let F5 accidentally copy an old file selection hidden behind a
Network route. Registry availability must enforce this in core and CLI too.

### Locations switcher

Use **This device**, **Saved**, and, only when needed, **Other connected**.
Saved endpoints appear once even when mounted; unsaved active mounts go in Other
connected. A saved location's preferred name leads, host/protocol supports it,
and one short state appears at the right. Multiple deliberate saved aliases are
managed in Saved locations, rather than repeated as identical quick rows.

Keep Browse network, Connect to server and Manage saved reachable in a pinned
footer. Search matches names and canonical addresses in the bounded result set;
show truncation and offer the Network browser if there are more results. Avoid
probing servers or reading capacity when this menu opens. Local device filtering
must use platform classification; do not hide a drive solely because its path
looks technical or show a made-up “0 B free of 0 B”.

### Network tab and server view

Start with **Saved & connected** and **Nearby**. The first is stable and useful
away from the LAN; the second shows discovered service endpoints. Use Name,
Type and Status columns, one menu trigger per row, and a pinned header/filter.
SMB server rows lead to shares; saved SMB shares open their exact endpoint;
SFTP services open prefilled setup when identity/sign-in is missing.

An SMB server remains reachable in Nearby and through a share's **Browse server**
action even while its shares are mounted. Show short share names under the
server breadcrumb, state in its own column, and the full address in details or
Copy address. Never repeat the server name, capacity and a button group on every
share. Filter and manual share entry remain available after an enumeration error.

Discovery distinguishes **Looking**, **Found nearby**, **Previously seen**,
**Complete with no results**, **Partial results**, and **Unavailable**. “Found”
means advertised, not authenticated or healthy. Retain known saved/mounted rows
when discovery disappears. A successful empty result differs from failure;
partial failures keep successful results and expose a short reason with Details.

The workspace discovery worker remains shared. Refresh requests one bounded
refresh through core rather than spawning a per-pane scanner. Stop search ends
this view's explicit refresh interest; it does not turn off discovery for other
tabs. Previously seen timestamps and stale observations need new bounded API
fields if the current cache does not retain them. They must not be inferred
from a UI timer or confused with a server's availability.

### One connection editor

Lead with Address; recognize `smb://server/share`, `\\server\share`, and
`sftp://user@host:port/path`. Parsed fields stay visible and editable. Explicit
schemes set protocol; an unqualified host needs an explicit protocol choice.
Do not silently discard edits when switching protocol: retain separate in-memory
drafts, never credentials in address fields. Reject unsupported schemes,
password-bearing URLs, malformed escapes, invalid ports and ambiguous shares
before starting an operation; field errors preserve all non-secret input.

SMB shows Server and Share, plus Browse shares; a bare server routes to share
browsing. The OS owns SMB sign-in and mount permissions. SFTP shows Server,
Port, Username and Start folder. Do not invent SSH-agent, private-key or protocol
support controls without a verified provider contract. Advanced contains only
implemented, applicable settings; omit an empty disclosure.

“Save this location” reveals Name. “Connect at startup” is available only for a
saved location, defaults off, and means a silent attempt using existing sign-in.
It is separate from reconnecting an interrupted active provider. Save only
persists a shortcut without network work. Connect and open reports connection,
navigation and optional saving separately; failed saving never discards a
successful connection or retries authentication.

### Authentication and trust

Use one modal with a replaceable step, not nested dialogs. Bind the attempt to
its endpoint and invoking pane/tab revision. For SFTP, verify the host key
(server identity) before credentials are used. First-seen keys show host, port,
algorithm and full fingerprint for comparison, with explicit Trust and connect.
A changed key stops the attempt and offers Copy details and Close only; retain
the existing refusal policy and never offer an in-app override.

Prompt for a missing or rejected SFTP password with an explicit, unchecked
Remember password in system keychain choice. Store only after successful
authentication. Clear secret drafts when leaving the prompt. Failed keychain
storage is a separate outcome from successful sign-in. SMB instead explains
that system sign-in is pending; do not display an imitation OS login form.

### Saved locations and disconnect

Use the settings dialog's list/detail composition. Selecting a record reveals
its address, editable name, startup choice and truthful connection state. Add
and Edit reuse the same field components and validation as manual setup. Save
changes persists; Cancel discards edits. Confirm discarding dirty edits before
switching records or closing. A duplicate name is a field error or explicit
Replace decision, never silent upsert from a rename.

**Disconnect** ends a specific eligible mount and keeps the shortcut.
**Forget saved location** removes a specific shortcut and its startup flag,
keeps active connections/files, and explicitly keeps OS credentials. Renaming
must not create an accidental second shortcut. Multiple aliases and multiple
mounts require explicit selection; display meaningful mount paths/session
labels in details, not implementation IDs as primary labels.

Before disconnect, core checks affected tabs, views and jobs. Busy operations
refuse disconnect and link to the relevant queue item; no force option or silent
cancellation. Otherwise show the affected tabs and confirm when they would be
interrupted, then detach safely. An OS refusal retains mounted state with its
reason. System-owned mounts may offer instructions instead of an enabled action.

## State contract

Keep independent facts in core: **saved record**, **discovery observation**,
**mount instances**, **cached reachability**, **attempt**, and **pane route**.
One display status is selected for the current context; it must not overwrite
the underlying facts. A mounted share with failed I/O can be Unavailable;
absence from discovery cannot make a mounted share disconnected.

| State | Main action | What stays true |
| --- | --- | --- |
| Saved, never checked | Connect and open | Label Not connected; unknown reachability lives in details |
| Advertised service | Browse shares / Set up connection | No claim of authentication or mount |
| Connecting | Cancel attempt, or Stop waiting for OS work | Indeterminate stages, never invented percent |
| Needs credentials | Sign in | No background login dialog; saved record remains |
| First-seen key | Trust and connect / Cancel | Complete fingerprint available before trust |
| Changed key | Close / Copy details | Connection refused; trusted key not overwritten |
| Mounted and usable | Open | Navigation targets the exact mount and endpoint |
| Mount connected but folder denied/missing | Choose folder / Retry listing | Do not reconnect or report the whole server offline |
| Connection interrupted | Observe bounded retry / Stop retrying | Last window explicitly stale; unrelated pane works |
| Retries exhausted | Retry / Connection details / Go to Home | Remote route and intended path retained |
| Browse cancelled or failed | Retry / Enter share | Known shares retained and marked incomplete |
| Busy disconnect | Open queue / Close | No forced unmount or discarded transfer |
| Disconnected deliberately | Connect and open | No automatic remount; shortcut and remote route retained |
| Connected, save failed | Retry save / Continue without saving | Connection remains usable; retry only persistence |
| Unsupported service | Copy address / Relevant instructions | No in-app connection claim or automatic external launch |

Messages belong to the action they describe. Startup failures produce one quiet
summary with an attention count and per-record reasons; no persistent global
message about an unrelated server and no series of login windows. Opening an
affected saved item is the explicit way to continue sign-in. Aggregate summaries
do not replace the individual failures or silently clear them.

### Remote interruption and restore

Keep the last bounded listing window visible as **Last loaded … · Not current**,
with file mutations and unavailable reads disabled. Retain endpoint, relative
path, selection identifiers and scroll intent; after reconnection re-query and
revalidate identifiers before enabling commands. If no prior window exists,
show the same recovery panel without invented cached rows. Capacity becomes
Unavailable or a clearly dated last observation, never a fresh number.

Existing SFTP provider retries remain the single owner of transport recovery;
do not add a competing UI retry loop. A presentation state reports those
attempts. SMB failure can offer an explicit remount through its existing OS
adapter; discovery must never cause remount. A user's Stop retrying suppresses
automatic retry for that attempt, and Disconnect suppresses auto-remount until
an explicit connect or a later opted-in workspace startup.

Restore local tabs immediately. Unavailable remote tabs retain their
typed endpoint/path and a recovery state rather than silently becoming Home;
Go to Home is explicit. Successful reconnect still precedes restoring a live
remote listing. This **amends ADR-0091's safe-local-fallback restore
behavior**; [ADR-0115](../../docs/adr/0115-reconnect-before-live-remote-listing.md)
records that amendment. A missing remote must never resolve through a same-shaped local path.

Jobs own transfer outcomes. Show Waiting for connection only when the operation
engine reports it; otherwise preserve the typed failure and Review action.
Reconnection never promises every job resumed or blindly restarts writes.
Retain the existing SFTP offset-resume guarantees; SMB resume needs its own
provider/operation proof. Cancellation, partial output and recovery remain
visible through the operations redesign rather than a second network queue.

## Core and platform design

Keep the accepted provider split (ADRs 0038, 0090, 0092, 0095), continuous bounded
discovery (0086, 0089), and exact share identity. Extend their core projection
rather than introducing a frontend network database. No dependency is added by
this design pass and no protocol replacement is approved.

| Concept | Proposed ownership and contract |
| --- | --- |
| Endpoint identity | Core: protocol + canonical host/port + account where relevant + exact share/root semantics; preserve existing conservative canonicalization |
| Server | Browsable grouping of justified service identities; never merge `atheneum`, `atheneum.local`, an IP and a friendly label without existing identity evidence |
| Saved record | Stable opaque record ID with editable label and non-secret fields; deliberate aliases allowed |
| Mount instance | Concrete provider/OS mount ID, ownership, usable capabilities and affected views/jobs; multiple mounts may reference one endpoint |
| Catalogue projection | Core joins saved/discovered/mounted facts into bounded filtered windows, stable row IDs and typed actions |
| Attempt | Core ID, endpoint, action, stage, cancellation/abandon state, typed error and separate connect/save/open outcomes |
| Pane route | Core discriminated File / Network / Server / Unavailable remote route; versioned session persistence, typed history and command availability |
| Platform adapter | Existing OS discovery, share browse, open and disconnect; returns capabilities and structured reasons, never frontend shell strings |

Stable saved IDs **landed** with connections: the nickname is no longer the upsert
key. Existing records migrate once, preserving names, endpoints, startup flags and
credential account keys; the versioned schema is validated with an example next to
its loader. Existing nickname CLI entry points remain through an unambiguous
lookup. A rename changes a label, not endpoint identity, keychain account or
active mount.

Use additive, versioned API changes where possible: catalogue window query,
attempt query/events, explicit begin/cancel commands, pane route and action
capabilities. Names in this document describe contracts, not existing API
symbols. Events invalidate snapshots; stale attempt generations cannot publish
over a new request. Do not use strings parsed from error messages as state.

Slow discovery, browse, mount and connect work runs outside the workspace lock:
capture intent under lock, execute through bounded workers, reconcile under
lock. Merely moving a lock-held call to a background thread does not solve
blocking. Keep one shared attempt per exact endpoint/action where compatible;
multiple interested tabs subscribe, and closing one must not cancel another's
needed operation. A conflicting disconnect/connect is serialized explicitly.

Retain current browse bounds (15-second default request, 256 shares, 128 cached
servers) until measured work justifies a separate budget change. Add bounded
catalogue windows (proposed default 64, maximum 256) and bounded attempt results;
show retained/total or truncation honestly. Local filtering of a truncated
snapshot must say so. Do not scan an entire network, poll from each row, or do
capacity reads while composing menus.

Cancel distinguishes **cancel worker** from **abandon observation**. An external
OS window may outlive Stop waiting and its mount may appear later; refresh the
catalogue but do not navigate a cancelled or repurposed tab. Each navigation
intent captures pane, tab and route generation. If a successful attempt returns
after the user moved elsewhere, show Open in right/left pane instead of stealing
the current pane. Never launch another attempt just to acknowledge success.

### Protocol capability matrix

| Kind | Discovery | Connect/browse | Sign-in / disconnect |
| --- | --- | --- | --- |
| SMB | Existing platform discovery | Explicit OS share browse and assisted mount; exact matching Location proves success | OS authentication; one eligible mount, never forced |
| SFTP | Existing service discovery or manual address | Existing Quickthorn provider, ordinary listing and operations | Quickthorn prompt + OS keychain + host trust; existing provider lifecycle |
| NFS / AFP | May be advertised | Use existing OS-mounted folder; explain manual OS mount when absent | Platform ownership; no invented in-app setup |
| FTP / WebDAV / secure WebDAV | May be advertised | Explain external client requirement; Copy address is explicit | No unsupported Connect button |
| Computer-only discovery | Known machine | Explain no browsable service is known; allow explicit address entry | Do not infer working SMB from a computer advertisement |

Capabilities come from the running platform, including missing helpers and
privileged mounts. Linux, Windows and macOS may offer different browse and
disconnect actions; preserve useful shared navigation without falsely promising
identical OS dialogs. Native OS sign-in windows are not drawn as Quickthorn screens.

## Mockups and state coverage

Each state below had a generated concept image with synthetic data. The images
are not part of the public repository; the text contracts govern correctness.

| ID | Screen/state | Mockup |
| --- | --- | --- |
| N01 | Known-location switcher | Locations |
| N02 | Saved and connected endpoints | Network browser |
| N03 | Server shares and keyboard context menu | Shares |
| N04 | Successful empty discovery | No nearby servers |
| N05 | Discovery loading with partial results/error | Partial discovery |
| N06 | SMB manual setup and saving | Connect SMB |
| N07 | SFTP manual setup | Connect SFTP |
| N08 | Missing/rejected credentials | Sign in |
| N09 | First-seen server identity | Verify server |
| N10 | Changed server identity; blocked | Identity changed |
| N11 | Connecting; external system sign-in pending | Waiting for system |
| N12 | Connected ordinary file browsing | Remote workspace |
| N13 | SFTP interrupted connection; bounded retry | Reconnecting |
| N14 | SFTP retries exhausted; intended path retained | Unavailable |
| N15 | Saved-location management and editing | Saved locations |
| N16 | Busy disconnect refused | Location in use |
| N17 | Unsupported service discovered | Connection options |
| N18 | Invalid address/field validation | Invalid port |
| N19 | Several mounts for one endpoint | Choose mount |
| N20 | Connected successfully; shortcut save failed | Save failed |
| N21 | Forget a shortcut without disconnecting | Forget location |
| N22 | Cancelled/failed enumeration retains known shares | Share browse incomplete |

N13–N14 specifically illustrate **SFTP Work server at devbox.local**. Their
transfer observation needs explicit bounded provider/operation events in the
implementation; it is not evidence that today's UI exposes a Waiting state.
SMB uses explicit OS remount and its actual job outcome, never an assumed copy
of SFTP retry behavior.

Variants reuse these layouts: no filter matches uses N04 with Clear filter;
discovery entirely unavailable uses N05 without invented result rows; first
credential request uses N08 without its rejected-password error; SFTP connecting
uses N11 with provider stages and Cancel attempt; user-disconnected and failed
restore use N14 with their actual reason and Connect action. Permission-denied
listing uses N14 without offline/reconnect language. Empty saved manager uses
N15 with Add location; persistence/keychain failure uses N20 with the correct
failed action. These are copy/data variants, not additional approved screens.

### Implementation status (workspace-network-browser, 2026-09-13)

N01–N05, N17, N19 and N22 are this slice's mockup ownership (see
[PLAN.md](PLAN.md)). Their underlying product paths are implemented and
covered by core/CLI tests: the compact switcher (N01), the Saved &
connected/Nearby catalogue (N02), Server share drill-in (N03), completed-empty
vs. no-filter-match vs. unavailable discovery (N04), partial discovery with
retained rows (N05), unsupported-protocol capability explanation (N17), the
mount-choice modal (N19) and retained known shares after a failed/cancelled
enumeration (N22) all exist in `apps/quickthorn-desktop/frontend/src/panel/CataloguePanel.tsx`
and pass their headless equivalents. **Linux native capture and Playwright ran
green (11 passed, 0 failed, captured 2026-09-13T14:15:52.425Z).** Accepted goldens
are N01, N17, N19, and N22 only; N02–N05 and the scoped variants stay diagnostic.
Windows/macOS runtime is not claimed; this slice is archived (ADR-0112). See
the change's evidence README and
comparison.md for the
authoritative acceptance status.
N06–N16, N18 and N20–N21 belong to the connections (7) and recovery (8) slices,
not this one.

### Implementation status (workspace-network-connections, 2026-09-14)

N06–N12, N15–N16, N18 and N20–N21 are this slice's mockup ownership, with N19
integration (see [PLAN.md](PLAN.md)). Their product paths are implemented in
core/API/CLI/desktop: the one address-first SMB/SFTP editor with per-protocol
drafts and validation (N06, N07, N18), the trust step with the real algorithm and
complete fingerprint (N09) and changed-key refusal (N10), credential entry with
unchecked Remember password (N08), the typed connecting/OS-wait step (N11), the
connected remote pane (N12), saved list/detail management with dirty-edit
protection (N15), busy-disconnect refusal with a queue link (N16), separate save
failure with Retry save / Continue without saving (N20) and Forget without
disconnecting (N21). N19's mount-choice integration is shared with the browser slice.

Core adds stable opaque saved-record IDs with a versioned, atomically migrated
store, and one bounded attempt coordinator (typed stages, 32 pending / 32
subscribers / 128 terminal caps, default-64/max-128 windows, cancel and OS Stop
waiting, separate connection/open/save/keychain outcomes). CLI coverage is
`apps/quickthorn-cli/tests/workspace_network_connections.rs`; the desktop native spec is
`apps/quickthorn-desktop/frontend/e2e/workspace-network-connections.spec.ts`.
**Implementation is complete and archived 2026-09-14** (ADR-0113, ADR-0114).
Native capture is recorded under
evidence/workspace-network-connections.
Windows/macOS runtime is not claimed. No golden is accepted.

### Implementation status (workspace-network-recovery, 2026-09-19)

N13–N14 plus startup, deliberate-disconnect, denied-folder and job-state
variants are this slice's mockup ownership (see [PLAN.md](PLAN.md)). Groups 1–5
implemented the product; 6.1–6.3 ran the product loop. Native Playwright
**4 passed** on 2026-09-19 (18 captures). **No golden accepted.** Evidence:
evidence/workspace-network-recovery
and comparison.md.

N14 `unreachable_host`, legacy `unresolved_endpoint`, deliberate SMB disconnect,
and the startup count summary / per-record Sign in were driven on Linux
WebKitGTK. N13 live retry banner, the Waiting job band, cached-interruption N14,
and denied/missing-folder pane were **not** natively captured; they are recorded
in `captures.json → nativeLimits` with CLI/core coverage. Windows/macOS runtime
is not claimed. ADR-0115 supersedes ADR-0091; OpenSpec archive is still pending
finish — keep links at `openspec/changes/archive/2026-09-19-workspace-network-recovery/`.

### Enumerated concept corrections

These images are reviewable network compositions, not pixel specifications for
unchanged background chrome. Implementation must apply these explicit limits:

| Images | Correction or limit |
| --- | --- |
| All | Preserve the approved shell, latest density, icon-only pane search, single file-pane capacity footer, active/cursor/selection states, Queue and Undo; incidental omissions or duplicates do not amend them |
| All catalogue routes | File mutation shortcuts must be disabled by command availability despite generated enabled-looking shortcut labels |
| N04/N05/N17 | Use N02's same two-tab component and typography; filled-versus-underlined generated selection variants do not define different controls |
| N06–N11, N15–N16, N18–N21 | Use one centered, viewport-bounded modal layer with a dim backdrop and focus protection; generated vertical offsets or missing dimming are not alternate modality |
| N06–N11 | Before the first successful connection, retain the actual invoking route; do not show invented authenticated remote files or capacity behind the prompt |
| N08 | Omit the redundant Connect to server eyebrow; the sign-in title identifies this step |
| N09–N10 | Fingerprints are synthetic, not valid trust evidence; runtime uses the complete actual algorithm/fingerprint and accessible Copy |
| N12 | Success feedback is dismissible and transient; Connection details belongs to the location control/menu rather than permanently squeezing the breadcrumb |
| N13–N14 | Retained rows stay readable while actions are disabled; percentages, retry stages and operation states require actual core facts |
| N15 | Background discovery rows must say Found nearby or Previously seen, never infer Online; no additional catalogue columns are proposed |
| N19/N21 | Background Windows Network trees, local bookmarks and saved WebDAV rows are generated inventions; retain the N02/N03 catalogue and supported SMB/SFTP saved model |
| N22 | Reuse N03's Share/Status/overflow columns with Saved in state text; keep row menus available after browse failure |

## Layout, keyboard and accessibility

Use current workspace tokens, Phosphor controls, system fonts, and the latest
22/27/33px file-row density contract; earlier mockup row sizes are not a new
density decision. Catalogue rows may have a 44–48px two-line name area; share
rows remain compact and fixed height. Target 1280×800 and 1024×768 desktops,
with a 360–420px switcher and roughly 620–720px setup dialog bounded by viewport.

At a 25% pane split, keep Name/Status, place protocol on the name's second line,
and move secondary tools into overflow; search gets its own row. Never impose
a wide form inside a narrow pane: setup remains a viewport-bounded modal. The
Saved dialog collapses from list/detail to list then detail with Back at small
widths. Long hosts, IPv6 addresses, shares and fingerprints wrap in details and
have Copy; row truncation retains accessible full names.

Alt+F1/F2 retain their pane targets; Tab switches panes outside dialogs. Arrow
keys move the catalogue cursor, Enter invokes its typed primary action,
Shift+F10 opens its menu, Escape closes the innermost menu/dialog, and existing
Back returns through route history. Preserve focus by stable row ID through
refresh. Changes in network status must not move another row under a pointer
or steal focus from an input. Do not override text-field arrows or IME editing.

Name menu triggers by location, use semantic tables/lists and one focus model,
associate validation messages with fields, and announce stage changes politely
without announcing each polling update. Modal steps trap focus and restore it
to their invoker. State has text/icon support, not color alone; retain 4.5:1
text and 3:1 non-text contrast gates, reduced motion, and no moving file rows.
Night, neutral Dark and System inherit the same composition and need runtime
captures; the Daylight concepts do not certify their contrast.

## Delivery and verification

Implementation is tracked by three sequential OpenSpec changes after shell and
operations, orders 6–8 in [PLAN.md](PLAN.md). Browser (order 6) is archived; connections (order 7) is archived 2026-09-14
(ADR-0113, ADR-0114; Linux native capture green 2026-09-14, 3 passed / 0 failed,
26 captures, no golden accepted); recovery (order 8) is **implemented with native
evidence recorded 2026-09-19** (Linux WebKitGTK, 4 passed, 18 captures, no golden
accepted; N13 / Waiting band / denied-folder are nativeLimits). ADR-0115 accepted; archived 2026-09-19.

| Change | Design and implementation tracker | Acceptance |
| --- | --- | --- |
| [workspace-network-browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md) | [Design](../../openspec/changes/archive/2026-09-13-workspace-network-browser/design.md) · [tasks](../../openspec/changes/archive/2026-09-13-workspace-network-browser/tasks.md) | N01–N05, N17, N19, N22; typed routes, session migration, exact share markers, bounded catalogue and nonblocking browse |
| [workspace-network-connections](../../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md) | [Design](../../openspec/changes/archive/2026-09-14-workspace-network-connections/design.md) · [tasks](../../openspec/changes/archive/2026-09-14-workspace-network-connections/tasks.md) | N06–N12, N15–N16, N18, N20–N21; N19 integration, stable IDs, one editor, shared attempts, trust, save failure and busy refusal — **archived 2026-09-14 (ADR-0113, ADR-0114); Linux native capture green 2026-09-14; no golden accepted** |
| [workspace-network-recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md) | [Design](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/design.md) · [tasks](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/tasks.md) | N13–N14 and recovery variants; retained remote intent, local startup readiness, provider retry and byte-exact transfer outcome — **implemented 2026-09-19; Linux native 4 passed, 18 captures, no golden; N13 not natively captured; ADR-0115 accepted; archived 2026-09-19** |

Every slice includes shared contracts, CLI domain-effect checks and desktop
acceptance. Browser deliberately kept the existing setup path until connections
landed; that path is now the unified editor. Recovery consumes the landed
attempt/store contracts — stable record IDs, typed stages, separate
connection/open/save/keychain outcomes, and cancel versus Stop waiting — rather
than defining its own connection lifecycle, and has changed the previous remote
fallback and startup ordering. ADR-0115 supersedes ADR-0091; archived 2026-09-19. The
task lists are the execution authority; the state map above remains the design
acceptance map.

Each change drives the existing native harness at both desktop sizes and pane
splits, with Daylight/Night/Dark/System, long names and density/icon variants.
Record real captures and differences under `evidence/<implementation-change>/`.
The recovery change closes with the complete N01–N22 walkthrough.

Trace `quickthorn-core`, `quickthorn-api` snapshots, `quickthorn-platform` adapters, `quickthorn-vfs`
recovery, `quickthorn-ops` state, `quickthorn-cli`, desktop, TUI and session loaders. Update
the `locations`, `network-share-controls`, `connection-manager`, `remote-connect`,
`assisted-network-mount`, `desktop-connections`, frontend API and session specs
where their contracts change. TUI/CLI may present these flows differently, but
must expose the same domain actions and refuse the same unsafe operations.

Use FakeDiscovery, fake OS openers/drives, FakeVfs and the local SFTP fixture;
assert domain effects, operation counts and bounded work rather than elapsed
time. Run affected crate tests, frontend checks, API snapshots, fmt and scoped
Clippy. Do not run soak tests without a separate request. If a missing native
test surface needs new infrastructure, identify that separate project before
building it, following AGENTS.md.

## Decisions to carry into implementation

Treat discovered names and errors as untrusted display text: escape markup,
normalize control characters for display, and copy only the validated canonical
address. Bounded diagnostic details redact credentials, URL user-info secrets
and OS command output that could contain them. Raw mount paths belong only in
explicit details and diagnostics.

The recommended choices are pane-based discovery, explicit shortcut identity,
one core attempt model, and retained unavailable remote routes. The three changes
above track those decisions, with ADR judgment at archive because they change
shared boundaries and restore behavior; browser and connections landed the route,
stable-ID and attempt contracts. Recovery explicitly amends ADR-0091's startup
ordering and remote fallback. Current ADRs remain authoritative until the
remaining changes archive. Defer native
SMB replacement, new protocols, background transfer daemons, automatic OS
mounting of discovered servers, secret export and unproven resume support.
