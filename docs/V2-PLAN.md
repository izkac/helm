# Quickthorn — V2 Plan: The GUI Excellence Release

**Status:** Historical plan (2026-08-02). For current work see [roadmap.md](roadmap.md).
It was written against `design/gui-redesign`, which is not in this repository.
**Companion to:** [MVP-PLAN.md](MVP-PLAN.md). V2 is **strictly post-MVP**: it starts
only when every MVP exit criterion is green, and it does not redefine MVP scope.

---

## 1. What V2 is

**V2 takes Quickthorn's desktop and terminal GUIs from usable to top-notch — state-of-the-art
UX, excellent discoverability, beautiful aesthetics — without adding any new core
subsystem.**

The demo-to-a-stranger bar: a Total Commander user opens V2 and finds every feature
without knowing a single keybinding; a keyboard purist never touches the mouse; both
frontends (desktop and TUI) feel like one product, and the whole thing looks like it
was designed in 2026, not inherited from 1996.

V2 is an **engineering-and-design release, not a feature-subsystem release.** The
flagship subsystems (Quickthorn Index, Ask Quickthorn, Rules, Quickthorn Send, cloud providers,
sync/compare, tags) are V3+ material, one flagship per release (see §7).

---

## 2. Decision record

Decisions D1–D13 were made in the grilling session (2026-08-02). They govern every
slice below; changing one requires amending this plan.

| # | Decision | Alternatives rejected |
|---|---|---|
| D1 | V2 is strictly post-MVP; MVP ships first on its existing exit criteria | Folding remaining MVP scope into V2 |
| D2 | V2 = GUI excellence only; flagship subsystems deferred to V3+, one per release | Bundling a flagship into V2 |
| D3 | Ask Quickthorn (NL command layer) is **out of V2** — spike-first when its version comes | Committing it to V2 unspiked |
| D4 | The V2 quality bar covers **both** frontends | Desktop-only polish |
| D5 | `quickthorn-tui` v1 (MVP-PLAN §6.1, "post-MVP release #1") **merges into V2** — one release, both frontends excellent | Shipping TUI v1 as its own release first |
| D6 | Remaining MVP work is a hard prerequisite; the Phase-5/6 deferred chrome (viewer window, quick-view overlay, find-results UI, multi-rename dialog, connection manager UI) is **V2 scope**, per the deferral notes in MVP-PLAN | Pulling deferred chrome back into MVP |
| D7 | V2 includes a real **visual-identity pass**: icon set, density modes, motion budget, themes — not just polish of the current look | Engineering-only release with taste (Option A) |
| D8 | **Night Quickthorn is not sacred** — it enters the identity exploration as a candidate and can lose | Treating the current theme as fixed |
| D9 | Slice order: **a → b → c → d** (§4). Identity pass last so it designs for both frontends at once | Identity-first (would restyle chrome twice) |
| D10 | No GPU hardware is available (dev is all-VM). Perf gating during V2 is **relative** (regression vs. recorded VM baseline); closing R9 on real hardware is a **V2 release-blocking gate** (§5) | Asserting absolute 60 fps on a software rasteriser — an always-red gate gets ignored |
| D11 | V2 is **one release**; slices are internal checkpoints. Public pre-releases allowed | Shipping each slice as its own release |
| D12 | Chrome verdicts: **function-key bar ships, on by default, hideable** (TC precedent; renders the command registry). **No permanent app bar** — menu access (Settings/Help/Themes) lives at the right end of the fn-bar, in the palette, and on F1. *(Superseded 2026-09-08 by `workspace-shell-redesign`: the app-owned toolbar landed, and Settings/Help/Themes and Find moved into it so they survive a hidden shortcut bar. The palette and F1 routes are unchanged.)* **In-app DnD committed; drag-out-to-OS best-effort** per risk R3 | Always-on app bar + hamburger; guaranteed OS drag-out |
| D13 | **Explicitly OUT of V2** (scope-creep guard, R7): Ask Quickthorn, Quickthorn Index, Rules, Quickthorn Send, cloud providers, sync/compare, tags & collections, drag-out-to-OS guarantees, plugin API, internal editor, any new core subsystem | — |

**Amendment A1 (2026-08-06): D6 reversed.** The 2026-08-05 checklist reconciliation
([MVP-PLAN §5](MVP-PLAN.md)) surfaced the circularity D6 created: four MVP checklist items
require exactly the V2-a chrome, while D1 blocks V2 until every MVP exit criterion is green.
Resolution: the deferred desktop chrome moves back into MVP as **Phase 7 slice 7-iii**
(MVP-PLAN §2 Phase 7). V2-a is subsumed — its scope and exit criteria transfer verbatim, and
§4 below is retained as the spec seed for 7-iii. Slice order (D9) becomes **b → c → d**.
D10 extends backwards to cover 7-iii: the chrome is perf-gated *relatively* against the
recorded VM baseline during MVP, and closing R9 on real hardware remains a release-blocking
gate exactly as stated.

---

## 3. Scope

### In V2

| Slice | Contents |
|---|---|
| **V2-a — Deferred chrome (desktop)** — *moved to MVP as Phase 7 slice 7-iii (amendment A1)* | F3 viewer window; Ctrl+Q quick-view overlay; Alt+F7 find-results panel; Ctrl+M multi-rename dialog; connection manager UI |
| **V2-b — Discoverability layer (desktop)** | Mouse completeness (click/double-click/Ctrl-Shift select rows, clickable + closable tabs, draggable splitter); function-key bar (D12); column headers with click-to-sort; breadcrumb path bar; location strip (Locations made visible); quick-filter bar; context menu from the command registry; in-app drag & drop; help overlay generated from the live keymap (F1) |
| **V2-c — quickthorn-tui v1** | Viewer, search UI, connection manager, quick filter, theming within terminal constraints, job panel / progress strip; packaged as a single static binary |
| **V2-d — Visual identity + polish** | Timeboxed design exploration (2–3 candidates incl. Night Quickthorn; icon-set style; density; motion) → implement the winner on both frontends; motion/micro-interaction pass within the no-motion-on-rows rule; soak |

### Out of V2

Everything in D13, plus anything requiring a new core subsystem. Additions require
removing something or a written decision-log entry (R7 contract, same as MVP).

---

## 4. Slices and exit criteria

Slices are sequential internal gates (D11). Each follows the repo's OpenSpec workflow;
ADRs land per archived change per `docs/decisions.md`.

### V2-a — Deferred chrome (desktop)

> **Moved to MVP (amendment A1, 2026-08-06).** This slice now ships as MVP Phase 7
> slice 7-iii; the section is retained as its spec seed — scope and exit criteria
> transfer verbatim. V2 proper begins at V2-b.

Pure frontend work against proven core APIs (Phase 5/6 shipped core + CLI for all of
it). The cheapest possible start, and it exercises the bridge before V2-b leans on it.

- F3 viewer window (text/hex/image) over `ViewerSession`; Ctrl+Q quick-view overlay in
  the inactive pane with live cursor sync.
- Alt+F7 find-results panel over the `FindSession` virtual listing; feed-to-listbox.
- Ctrl+M multi-rename dialog with live before→after preview; apply/undo.
- Connection manager UI over `connections.*` (list/save/delete/connect, keychain
  status, TOFU prompt surface).

**Exit:** every Phase-5/6 workflow completable in the desktop UI; Playwright coverage
for each; P2 untouched (all still drivable via `quickthorn-cli`); no product logic above
`bridge.rs` (existing bridge-purity test stays green).

### V2-b — Discoverability layer (desktop)

The heart of the release. Reference: `design/gui-redesign/` mockups (updated to D12).

- Mouse completeness: click = cursor, double-click = open, Ctrl/Shift-click select;
  tabs clickable/closable (`cursor.to` finally wired); draggable pane splitter.
- Function-key bar (D12): F3–F8, Alt+F7, Ctrl+P as clickable kbd-cap buttons; menu
  button at the right end; hideable in settings.
- Column headers (Name/Size/Modified) with click-to-sort and visible sort direction.
- Breadcrumb path bar (clickable segments, provider icon, streaming indicator);
  location strip (drives, NAS, saved SFTP with reachability; the Alt+F1/F2 menu made
  visible); quick-filter bar with match counter.
- Context menu generated from the command registry; in-app drag & drop between panes.
- Help overlay (F1): searchable keymap **generated from the live keymap** — docs can
  never drift from bindings.

**Context menu: implemented and accepted.** The packaged WebKit loop proves
non-cursor targeting, View and prompt-backed Rename effects, live binding
updates, accessible menu structure, viewport containment, keyboard traversal,
Escape dismissal, and focus restoration.

**In-app drag and drop: implemented and accepted.** The packaged WebKit loop
proves durable copy and move effects, chosen-set behavior, refused drops, and
feedback cleanup against the exact release binary.

**V2-b: complete.** F1 Keyboard Help projects the full active registry and
keymap, including alternate bindings, unbound commands, and a real Settings
rebind after reopen. The pointer-driven and keyboard-only daily workflows both pass
against the exact packaged WebKit release binary with durable file, viewer, and
find assertions. Palette and Help expose every registered command; the fn-bar,
context menu, pane chrome, and row controls retain the common mouse surfaces.

**Exit:** a full TC-day workflow (navigate → filter → select → copy → rename → view →
find) completable **mouse-only and keyboard-only** in the Playwright suite; every
command discoverable via at least two surfaces (palette, fn-bar, context menu, help);
contrast and no-row-motion CI gates stay green.

### V2-c — quickthorn-tui v1

The Phase-3½ skeleton grown to a full daily driver (MVP-PLAN §6.1 scope, merged per
D5): viewer, search UI, connection manager, quick filter, theming within terminal
constraints, job panel / progress strip. Single static binary packaging
(`cargo install quickthorn-tui`, scp-able to a NAS).

**Foundation, viewer, search, palette, and connections complete (2026-08-13).** The shipped shell
now has four semantic themes, responsive dual-pane (≥80 columns), active-only (<80), and
minimum-safe layouts; live Ctrl+F filtering; an honest queue strip; and an F2 full-screen Jobs
panel with bounded errors and typed pause/resume/recovery/cancel/conflict controls. A committed
dependency-free PTY loop drives the real release binary through filter, resize, F5 copy, F2, and
a parked conflict decision, then checks exact destination bytes and the durable terminal job
state. F3 owns a bounded text/hex/image-metadata viewer, while Ctrl+Q adds cursor-following quick
view. Alt+F7 owns a full-screen bounded search form and results workspace.

Ctrl+P now opens the live command palette, including **Open Connection Manager**. The manager
lists saved SFTP entries with connected and credential state, provides keyboard-only create,
edit, connect, open, disconnect, refresh, and confirmed delete, and uses a secret-free form.
Stored credentials connect without a prompt; first-time passwords are saved to the keychain only
after success. First-seen host keys require typed acceptance, while changed keys have no accept
route. A successful connection opens its remote root in the active pane. The connection view
falls back to a resize message below 30×6. An isolated release-binary PTY loop proves palette
entry, save, password and TOFU prompts, remote-pane open, disconnect, mismatch refusal, delete,
and secret-free TOML persistence against an embedded SFTP fixture. **Both remaining gates closed
2026-08-24.** Static packaging (`scripts/package-tui-static.sh`, Docker `rust:alpine`) produces a
checksummed static `x86_64-unknown-linux-musl` binary, verified by an `ldd`/`file` message-text
probe rather than exit code; `release.yml`'s `tui-static` job reproduces the same build and check
on tag/dispatch triggers and attaches the artifact to the draft Release or workflow artifacts.
The final plain-SSH acceptance (`scripts/e2e-tui-ssh.sh`) drives the packaged binary over a real
`ssh -tt` PTY into a throwaway glibc-free Alpine sshd container through the full daily workflow —
startup render, navigation, Ctrl+F filter, F5 copy with byte-exact ssh readback, F3 view, Alt+F7
search, and clean exit — and passed green.

**V2-c: complete.** The daily workflow passes over plain ssh against the packaged
static binary through the same core code paths as desktop, with the terminal
keymap variant honored.

**Exit:** full daily workflow over plain ssh; every capability exercised through the
same core code paths as desktop; terminal keymap variant honored.

### V2-d — Visual identity + polish

- Timeboxed exploration (precedent: `design/signature-theme/`): 2–3 full-identity
  candidates as HTML mockups — palette, icon-set style (hand-drawn consistent set vs.
  adopting an open set, decided in the exploration), density modes, motion language.
  Night Quickthorn enters as a candidate (D8). User picks.
- Implement the winner across desktop **and** TUI (as far as terminal constraints
  allow); tokens stay role-named; theme system extends, doesn't fork.
- Motion/micro-interaction pass within the existing budget (chrome only; the
  no-motion-on-rows CI gate is untouchable); empty states and first-run intro updated
  to the final look.

**Exit:** the picked identity live on both frontends; all CI gates green; V2 release
cut (packaging per MVP Phase 7 pipeline).

---

## 5. Cross-cutting requirements & risks

- **P1–P4 hold unchanged.** Budgets, headless-drivability, TC keymap, regression
  contract. New UI surfaces are projections of existing core state over the bridge.
- **Relative perf gating (D10).** During V2, UI perf is gated as *regression vs. a
  recorded VM baseline*, not absolute fps — the `QUICKTHORN_UI_AUTORUN=1` instrument already
  measures; V2 adds baseline-compare.
- **R9 closure is release-blocking.** Before V2 ships, the frame budget must be
  verified on real GPUs (bare-metal Linux, X11 + Wayland, Intel/AMD/NVIDIA). Options
  carried by this plan: a cheap reference mini-PC line item, or a beta-tester hardware
  matrix during the V2-d soak. A "state-of-the-art GUI" that never measured a real
  GPU does not ship.
- **No designer on the project.** The identity pass is mockup-driven with a user pick
  (signature-theme precedent); the exploration is timeboxed so it can't swallow the
  slice.
- **Scope creep (R7).** The D13 OUT list is the contract. "Just a small subsystem" is
  how V2 becomes V-never.

---

## 6. Glossary

| Term | Meaning |
|---|---|
| **Discoverability layer** | The set of UI surfaces (fn-bar, palette UI, column headers, breadcrumbs, location strip, context menus, help overlay, mouse support) that make existing core commands findable without prior knowledge |
| **Chrome** | Persistent UI frame around the file panels (bars, strips, headers). V2 keeps it minimal by policy (D12) |
| **Deferred chrome** | Desktop/TUI UI for features whose core + CLI shipped in Phase 5/6 with "UI chrome deferred post-MVP" — V2-a/V2-c scope |
| **Function-key bar (fn-bar)** | Bottom button bar of clickable F-key commands (modernized TC button bar); renders the command registry; hideable (D12) |
| **Location strip** | Per-pane chip row of browsable roots (drives, NAS, SFTP) with reachability status; the visible form of the Locations model |
| **Help overlay** | F1 searchable keymap/command explorer generated from the live keymap data |
| **Visual identity pass** | The V2-d design project: palette, icon set, density, motion, themes — decided by mockup candidates and a user pick |
| **Slice** | An internal V2 checkpoint (a–d) with its own exit criteria; not a release (D11) |
| **Relative perf gate** | CI comparison of UI frame metrics against a recorded baseline from the same (VM) renderer, replacing absolute fps assertions until R9 closes (D10) |
| **Reference hardware** | Bare-metal machine(s) with real GPUs on which the absolute frame budget is verified before release |

---

## 7. Post-V2 horizon (unchanged in substance)

MVP-PLAN §6 survives, minus §6.1 (absorbed into V2-c per D5). Ranked candidates for
V3+, **one flagship per release** (D2): Quickthorn Index (cross-location search/analytics) →
Ask Quickthorn (spike-first, D3) → Rules (watched-folder automation) → Quickthorn Send (LAN
transfer) → remote core over SSH (ADR-0004) → sync/compare → cloud providers →
tags/collections → portable mode. Each gets its own grilling and plan when its time
comes.
