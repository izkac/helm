//! The acceptance run: proving the shell works without a human at the
//! keyboard.
//!
//! # Why this exists at all
//!
//! Two defects in this change were invisible to the Rust test suite and
//! visible only by running the window and looking at it: a `devUrl` that made
//! the webview load from a dev server that was not running, and a missing
//! Tauri capability that stopped the frontend hearing a single event. Both
//! times every test was green.
//!
//! That is a whole class — anything between the Rust boundary and the
//! rendered pixels — and this is the only gate that can see it.
//!
//! # What it measures, and what it enforces
//!
//! Everything is measured everywhere. What is *enforced* depends on what the
//! host can honestly answer:
//!
//! | Check | Enforced |
//! | ----- | -------- |
//! | a window rendered, with a full window of rows | always |
//! | an invalidation event reached the frontend | always |
//! | windowed query roundtrip (R2, < 5 ms) | always |
//! | frame budget (60 fps) | only where the host declares trustworthy graphics |
//!
//! The frame budget is gated because this project's development machine is a
//! virtual guest with a software adapter, and CI runners have no GPU either.
//! Asserting 60 fps there would be red on every run, and a gate that is
//! always red is ignored within a week (`docs/benchmarks.md` rule 0, and the
//! same reasoning `QUICKTHORN_BENCH_MULTIPLIER` already encodes for the Rust
//! benchmarks). Asserting nothing about frames would instead let R9 quietly
//! stop being tracked, so the numbers are always reported and always labelled.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Set to `1` / `queue` / `queue-restart` to run a non-interactive scenario.
pub(crate) const AUTORUN_VAR: &str = "QUICKTHORN_UI_AUTORUN";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=queue`.
pub(crate) const QUEUE_UI_OK: &str = "QUEUE_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=queue-restart`.
pub(crate) const SHOW_AND_WAIT_OK: &str = "SHOW_AND_WAIT_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=intro` (task 8.3):
/// the intro rendered, dismissed itself through its own real dismissal
/// path, and — this is the part the token actually asserts — a
/// `Query::Settings` the frontend re-issued *after* dismissal showed
/// `first_run_seen = true` on a fresh read, not merely that the dialog
/// closed. Those are different claims: a `<dialog>`'s `.close()` flips its
/// `open` attribute unconditionally, even when the `UpdateSettings`
/// dispatch it triggers fails (an unwritable settings path, a core
/// refusal), so "the dialog closed" alone was verified to print this token
/// with exit 0 on a write that never landed — see `report_intro_result`'s
/// non-`ok` branch for what that now produces instead.
pub(crate) const INTRO_UI_OK: &str = "INTRO_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=theme-cycle` (F23 /
/// route 2, Part B): `execute("ui.theme_cycle")` — the same `execute` a
/// keybinding would reach, since `ui.theme_cycle` ships with none by
/// deliberate task-4.1 design — changed the `data-theme` attribute with no
/// restart. See `report_theme_cycle_result` for what "changed" means and why
/// that, not a hardcoded target value, is the thing asserted.
pub(crate) const THEME_CYCLE_UI_OK: &str = "THEME_CYCLE_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=overlays`
/// (phase-2b-ii-overlays): the scripted path opened the command palette
/// via `palette.open`, executed a palette pick with a domain side effect
/// (`hotlist.add`), and a fresh `Query::Hotlist` showed a new entry —
/// not merely that the dialog opened. See `report_overlays_result`.
pub(crate) const OVERLAYS_UI_OK: &str = "OVERLAYS_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=locations-menu`
/// (phase-2b-ii-locations-menu): opened the locations overlay via
/// `panel.drive_menu`, picked a location whose root differs from the
/// target pane path, and a fresh `Query::Workspace` showed that pane's
/// active path equal to the chosen root — not merely that the dialog
/// opened. See `report_locations_menu_result`.
pub(crate) const LOCATIONS_MENU_UI_OK: &str = "LOCATIONS_MENU_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=config-ui`
/// (phase-7-ii-config-ui, task 8.1): the Config UI overlay opened through
/// `execute("ui.settings_open")` and the shell's ordinary overlay routing,
/// and then **both** of the capabilities it exists to add were driven and
/// re-read from core:
///
/// - a theme picked from inside the window changed what a fresh
///   `Query::Settings` answers *and* what `data-theme` resolves to, live;
/// - a chord rebound through the editor's own `Command::RebindKey` path is
///   what a fresh `Query::ResolveChord` now answers with — the same
///   resolution a keypress goes through.
///
/// The dialog merely opening must never print this, for the reason
/// [`INTRO_UI_OK`]'s comment records: that mode once exited 0 on a settings
/// write that never landed, because it asserted on the dialog's own `open`
/// attribute rather than on a re-read of what core stored. Every field here
/// is therefore a value read back *after* the act, and the verdict is
/// `configUiAutorunSucceeded` in `frontend/src/overlays/autorun-proof.ts`
/// (unit-tested there against each way a broken shell could still look
/// green). See [`report_config_ui_result`].
pub(crate) const CONFIG_UI_OK: &str = "CONFIG_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=viewer`
/// (phase-7-iii-deferred-chrome, task 2.4): the viewer opened through
/// `execute("view.open")` (F3's command), a fresh `Query::View` returned a
/// real payload, `view.set_mode` hex re-queried as hex, a scroll segment
/// paged the large fixture through bounded View windows while sampling
/// frames, and after dismiss a fresh View failed with `NoViewerSession` —
/// not merely that the dialog opened. See [`report_viewer_result`].
pub(crate) const VIEWER_UI_OK: &str = "VIEWER_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=quick-view`
/// (phase-7-iii-deferred-chrome, task 3.3): quick-view enabled through
/// `execute("view.quick_toggle")`, a fresh `Query::QuickView` returned the
/// cursor file, cursor move synced a *different* path on a fresh QuickView,
/// and after toggle-off a fresh QuickView failed with `QuickViewDisabled` —
/// not merely that the inactive pane swapped locally. See
/// [`report_quick_view_result`].
pub(crate) const QUICK_VIEW_UI_OK: &str = "QUICK_VIEW_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=find`
/// (phase-7-iii-deferred-chrome, task 4.4): find started through
/// `execute("find.start")`, a fresh `Query::Find` reached complete with
/// hits, `find.jump` landed the pane cursor on the hit (fresh Workspace),
/// and after cancel a fresh Find failed with `NoFindSession` — not merely
/// that the dialog opened. See [`report_find_result`].
pub(crate) const FIND_UI_OK: &str = "FIND_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=multi-rename`
/// (phase-7-iii-deferred-chrome, task 5.4): preview → apply → job settle →
/// verify renamed entries via a fresh listing query → undo → verify restore
/// — not merely that the dialog opened. See [`report_multi_rename_result`].
pub(crate) const MULTI_RENAME_UI_OK: &str = "MULTI_RENAME_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=connections`
/// (phase-7-iii task 6.4). Printed only when save → first-time connect +
/// TOFU accept → connected + remote listing → disconnect → delete all
/// verified via fresh queries, and host-key-mismatch refusal observed.
pub(crate) const CONNECTIONS_UI_OK: &str = "CONNECTIONS_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=listing-stall`.
pub(crate) const LISTING_STALL_UI_OK: &str = "LISTING_STALL_UI_OK";

/// Machine-readable success token for `QUICKTHORN_UI_AUTORUN=context-menu`.
pub(crate) const CONTEXT_MENU_OK: &str = "CONTEXT_MENU_OK";

pub(crate) const CONTEXT_MENU_AUTORUN_FILE_A: &str = "quickthorn-context-menu-autorun-a.txt";
pub(crate) const CONTEXT_MENU_AUTORUN_FILE_B: &str = "quickthorn-context-menu-autorun-b.txt";

/// Basename the viewer autorun seeds under the workspace root for the
/// scroll segment (many lines so `loadNextPage` / View offset advances).
pub(crate) const VIEWER_AUTORUN_LARGE_FILE: &str = "quickthorn-viewer-autorun-large.txt";

/// Basename A for the quick-view autorun discriminating pair — enable lands
/// here; cursor move must leave this path.
pub(crate) const QUICKVIEW_AUTORUN_FILE_A: &str = "quickthorn-quickview-autorun-a.txt";

/// Basename B for the quick-view autorun discriminating pair — after
/// `cursor.to` / Down, a fresh QuickView must name this file (not A).
pub(crate) const QUICKVIEW_AUTORUN_FILE_B: &str = "quickthorn-quickview-autorun-b.txt";

/// Seed directory under the workspace root for the find autorun fixture tree.
pub(crate) const FIND_AUTORUN_SEED_DIR: &str = "quickthorn-find-autorun";

/// Basename the find autorun jumps to — name pattern matches only this file
/// under the seed dir (discriminating loser: a decoy with a different name).
pub(crate) const FIND_AUTORUN_TARGET_FILE: &str = "quickthorn-find-autorun-hit.txt";

/// Decoy basename that must NOT match the find name pattern.
pub(crate) const FIND_AUTORUN_DECOY_FILE: &str = "quickthorn-find-autorun-decoy.md";

/// Basename A for the multi-rename autorun discriminating pair.
pub(crate) const MULTI_RENAME_AUTORUN_FILE_A: &str = "quickthorn-multirename-a.txt";

/// Basename B for the multi-rename autorun discriminating pair — must rename
/// to a different destination than A.
pub(crate) const MULTI_RENAME_AUTORUN_FILE_B: &str = "quickthorn-multirename-b.txt";

/// How many lines the large viewer fixture contains — enough for several
/// `VIEW_WINDOW_LEN` (50) page advances; derived here so the seed and any
/// test that checks the file agree without a brief-typed magic number.
pub(crate) const VIEWER_AUTORUN_LARGE_LINES: usize = 400;

/// Set to `1` on a host whose graphics can be trusted to time a frame — bare
/// metal with real acceleration. Absent means "measure and report, do not
/// enforce".
pub(crate) const TRUST_TIMING_VAR: &str = "QUICKTHORN_UI_TRUST_TIMING";

/// Which non-interactive scenario, if any, the shell should run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutorunMode {
    /// Interactive window.
    Off,
    /// Phase 2B-i scroll / R2 / event-path acceptance (`QUICKTHORN_UI_AUTORUN=1`).
    Acceptance,
    /// Phase 3B queue product loop: copy settle + conflict resolve + handoff.
    Queue,
    /// Phase 3B restart: abandoned work visible, idle without ResumeRecovered.
    QueueRestart,
    /// Task 8.3: the first-run intro drives its own dismissal and exits —
    /// see `frontend/src/intro/autorun.ts` and `main.tsx`'s
    /// `runIntroAutorun`. There is no `xdotool` on the box this runs on, so
    /// nothing outside the window can send it a synthetic Esc; the frontend
    /// has to drive its own dismissal path instead.
    Intro,
    /// F23 / route 2 (Part B), `QUICKTHORN_UI_AUTORUN=theme-cycle`: dispatch
    /// `execute("ui.theme_cycle")` — the real command-dispatch path, the same
    /// one a keybinding would reach — and confirm the resolved `data-theme`
    /// attribute changed with no restart. Separate from `Acceptance` (which
    /// only reports whatever theme booted the process, `resolved_theme`) and
    /// from `Intro`: this is the one autorun mode that proves a *live*
    /// settings change reaches the DOM.
    ThemeCycle,
    /// Phase 2B-ii overlays smoke (`QUICKTHORN_UI_AUTORUN=overlays`): open the
    /// command palette through `palette.open`, execute a pick that mutates
    /// domain state (`hotlist.add`), and require a fresh `Query::Hotlist`
    /// to show the new entry before printing [`OVERLAYS_UI_OK`].
    Overlays,
    /// Phase 2B-ii locations-menu smoke (`QUICKTHORN_UI_AUTORUN=locations-menu`):
    /// open the locations overlay via `panel.drive_menu`, pick a location
    /// with a different root, and require the target pane path to equal
    /// that root before printing [`LOCATIONS_MENU_UI_OK`].
    LocationsMenu,
    /// phase-7-ii-config-ui task 8.1 (`QUICKTHORN_UI_AUTORUN=config-ui`): open the
    /// Config UI overlay via `ui.settings_open`, pick a theme other than the
    /// stored one, rebind a free chord, and require a fresh `Query::Settings`
    /// *and* a fresh `Query::ResolveChord` to reflect both before printing
    /// [`CONFIG_UI_OK`]. Distinct from [`AutorunMode::ThemeCycle`], which
    /// drives `ui.theme_cycle` — a command with no binding and no picker —
    /// and so proves nothing about whether a person at the window can reach
    /// the theme.
    ConfigUi,
    /// phase-7-iii-deferred-chrome task 2.4 (`QUICKTHORN_UI_AUTORUN=viewer`): open
    /// the viewer via `view.open`, re-query `Query::View`, switch mode,
    /// scroll the large seeded fixture through windowed View reads while
    /// sampling frames, close, and require a fresh View to fail with
    /// `NoViewerSession` before printing [`VIEWER_UI_OK`].
    Viewer,
    /// phase-7-iii-deferred-chrome task 3.3 (`QUICKTHORN_UI_AUTORUN=quick-view`):
    /// enable via `view.quick_toggle`, re-query `Query::QuickView`, move the
    /// cursor to the other seeded fixture, require a fresh QuickView path to
    /// change, toggle off, and require `QuickViewDisabled` before printing
    /// [`QUICK_VIEW_UI_OK`].
    QuickView,
    /// phase-7-iii-deferred-chrome task 4.4 (`QUICKTHORN_UI_AUTORUN=find`): start
    /// find via `find.start` on the seeded fixture tree, poll `Query::Find`
    /// to completion, jump a hit, require the pane cursor on that hit via a
    /// fresh Workspace query, cancel, and require `NoFindSession` before
    /// printing [`FIND_UI_OK`].
    Find,
    /// phase-7-iii-deferred-chrome task 5.4 (`QUICKTHORN_UI_AUTORUN=multi-rename`):
    /// select the seeded pair, preview → apply → settle job → verify renamed
    /// listing → undo → verify restore before printing [`MULTI_RENAME_UI_OK`].
    MultiRename,
    /// phase-7-iii-deferred-chrome task 6.4 (`QUICKTHORN_UI_AUTORUN=connections`):
    /// save → first-time connect + TOFU accept → connected + remote listing
    /// → disconnect → delete, plus host-key-mismatch refusal, before printing
    /// [`CONNECTIONS_UI_OK`].
    Connections,
    /// List-stall product loop: rendered stall → Cancel → cancelled → Retry
    /// → non-empty rows from the healed provider.
    ListingStall,
    /// Networking-visible-discovery product loop: deterministic drive and
    /// discovery fixtures, a real correlated SMB action, and fresh queries.
    Networking,
    /// Context menu product loop: target a fixture row that is not the core
    /// cursor, publish through the production menu orchestration, then View it.
    ContextMenu,
}

/// How long the shell waits for the frontend's report before giving up.
///
/// This is the timeout that catches a shell rendering **nothing**: the
/// WebKitGTK failure mode where the process is alive, the window never maps,
/// and no error is emitted. Without a deadline the run would hang forever and
/// CI would kill it with no diagnosis; with one it fails saying exactly that.
const REPORT_DEADLINE: Duration = Duration::from_secs(120);

/// R2's budget: a windowed query must round-trip in under 5 ms
/// (`ARCHITECTURE.md` §3).
const ROUNDTRIP_BUDGET_MS: f64 = 5.0;

/// One frame at 60 fps.
const FRAME_BUDGET_MS: f64 = 1000.0 / 60.0;

/// What the frontend measured. Mirrors `acceptance.ts`'s `Report`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Report {
    /// Rows the panel actually rendered at its fullest.
    pub rows_rendered: u64,
    /// Entries the tab reports having.
    pub total: u64,
    /// Invalidation events received during the scroll/event phase only.
    pub events_received: u64,
    /// Frame intervals during the scripted scroll, in milliseconds.
    pub frame_ms: Vec<f64>,
    /// Windowed-query roundtrips measured with the main thread **idle** —
    /// this is what R2's budget is about.
    pub roundtrip_ms: Vec<f64>,
    /// The same queries measured *during* the scripted scroll.
    ///
    /// Reported, never enforced. The gap between this and the idle figure is
    /// main-thread contention, not IPC cost, and holding a transport budget
    /// against a saturated event loop would be measuring the wrong thing.
    #[serde(default)]
    pub roundtrip_under_scroll_ms: Vec<f64>,
    /// What `document.documentElement` actually resolved `data-theme` to
    /// (`"dark" | "light" | "night-quickthorn"`, or `None` in system mode — see
    /// `theme.ts`'s `ThemeAttribute`). F23 / route 1: this is the only way
    /// the theme e2e script can assert that a persisted `ui.theme` reached
    /// the DOM before first render, since nothing else in the shipped
    /// desktop can drive `ui.theme_cycle` to prove it interactively.
    #[serde(default)]
    pub resolved_theme: Option<String>,
}

/// A single verdict line, for a human and for a script.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Verdict {
    pub passed: bool,
    pub timing_enforced: bool,
    pub rows_rendered: u64,
    pub total: u64,
    pub events_received: u64,
    pub frame_p50_ms: f64,
    pub frame_p95_ms: f64,
    pub roundtrip_p50_ms: f64,
    pub roundtrip_p95_ms: f64,
    /// Contended roundtrip p95 — informational, never a gate.
    pub roundtrip_under_scroll_p95_ms: f64,
    /// Passthrough of [`Report::resolved_theme`] — never judged here (only
    /// the e2e script that set `ui.theme` knows what value to expect), only
    /// carried into the machine-readable line so it can assert on it.
    pub resolved_theme: Option<String>,
    pub failures: Vec<String>,
}

/// Parse [`AUTORUN_VAR`] into a mode.
pub(crate) fn autorun_mode() -> AutorunMode {
    match std::env::var(AUTORUN_VAR) {
        Ok(value) if value == "1" => AutorunMode::Acceptance,
        Ok(value) if value == "queue" => AutorunMode::Queue,
        Ok(value) if value == "queue-restart" => AutorunMode::QueueRestart,
        Ok(value) if value == "intro" => AutorunMode::Intro,
        Ok(value) if value == "theme-cycle" => AutorunMode::ThemeCycle,
        Ok(value) if value == "overlays" => AutorunMode::Overlays,
        Ok(value) if value == "locations-menu" => AutorunMode::LocationsMenu,
        Ok(value) if value == "config-ui" => AutorunMode::ConfigUi,
        Ok(value) if value == "viewer" => AutorunMode::Viewer,
        Ok(value) if value == "quick-view" => AutorunMode::QuickView,
        Ok(value) if value == "find" => AutorunMode::Find,
        Ok(value) if value == "multi-rename" => AutorunMode::MultiRename,
        Ok(value) if value == "connections" => AutorunMode::Connections,
        Ok(value) if value == "listing-stall" => AutorunMode::ListingStall,
        Ok(value) if value == "networking" => AutorunMode::Networking,
        Ok(value) if value == "context-menu" => AutorunMode::ContextMenu,
        _ => AutorunMode::Off,
    }
}

/// Is any non-interactive autorun requested?
#[allow(dead_code)] // kept for callers that only need the boolean
pub(crate) fn is_autorun() -> bool {
    !matches!(autorun_mode(), AutorunMode::Off)
}

/// May frame timings fail the run on this host?
pub(crate) fn timing_is_trusted() -> bool {
    std::env::var(TRUST_TIMING_VAR).is_ok_and(|v| v == "1")
}

/// The deadline the watchdog uses. Exposed so the caller need not know it.
pub(crate) fn report_deadline() -> Duration {
    REPORT_DEADLINE
}

/// Percentile of an unsorted sample, or 0 for an empty one.
fn percentile(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let index = ((p / 100.0) * sorted.len() as f64).floor() as usize;
    sorted[index.min(sorted.len() - 1)]
}

/// Judge a report.
///
/// Split from the reporting side so every branch is testable without a
/// window — including the ones that matter most, which are the failures.
pub(crate) fn judge(report: &Report, timing_enforced: bool) -> Verdict {
    let mut failures = Vec::new();

    // --- always enforced: did the thing render at all? ---
    if report.rows_rendered == 0 {
        failures.push(
            "the panel rendered no rows — a shell that renders nothing must fail rather than \
             report an empty success"
                .to_owned(),
        );
    }
    if report.total == 0 {
        failures.push(
            "the tab reports no entries; point the run at a directory with content or it \
             proves nothing"
                .to_owned(),
        );
    }
    // A window must be *full*: rendering three rows of a 20,000-entry
    // directory is a broken panel, not a small one.
    if report.total > 0 && report.rows_rendered < report.total.min(20) {
        failures.push(format!(
            "the panel rendered {} rows of {} available — the window is not full",
            report.rows_rendered, report.total
        ));
    }

    // --- always enforced: the event path reached the webview ---
    if report.events_received == 0 {
        failures.push(
            "no invalidation event reached the frontend — this is exactly the missing-capability \
             failure that no Rust test could see"
                .to_owned(),
        );
    }

    // --- always enforced: R2 ---
    let roundtrip_p95 = percentile(&report.roundtrip_ms, 95.0);
    if report.roundtrip_ms.is_empty() {
        failures.push("no windowed queries were measured".to_owned());
    } else if roundtrip_p95 > ROUNDTRIP_BUDGET_MS {
        failures.push(format!(
            "windowed query roundtrip p95 was {roundtrip_p95:.2} ms, over R2's \
             {ROUNDTRIP_BUDGET_MS} ms budget"
        ));
    }

    // --- enforced only where the host can answer honestly: R9 ---
    let frame_p95 = percentile(&report.frame_ms, 95.0);
    if report.frame_ms.is_empty() {
        failures.push("no frames were measured".to_owned());
    } else if timing_enforced && frame_p95 > FRAME_BUDGET_MS {
        failures.push(format!(
            "frame p95 was {frame_p95:.2} ms, over the {FRAME_BUDGET_MS:.2} ms budget at 60 fps"
        ));
    }

    Verdict {
        passed: failures.is_empty(),
        timing_enforced,
        rows_rendered: report.rows_rendered,
        total: report.total,
        events_received: report.events_received,
        frame_p50_ms: percentile(&report.frame_ms, 50.0),
        frame_p95_ms: frame_p95,
        roundtrip_p50_ms: percentile(&report.roundtrip_ms, 50.0),
        roundtrip_p95_ms: roundtrip_p95,
        roundtrip_under_scroll_p95_ms: percentile(&report.roundtrip_under_scroll_ms, 95.0),
        resolved_theme: report.resolved_theme.clone(),
        failures,
    }
}

/// Render the verdict for stdout.
///
/// One machine-readable line, prefixed so a script can find it, plus a human
/// summary. The `timing_enforced` flag travels **in the payload**: a frame
/// number quoted later without its caveat is how "we measured 60 fps" becomes
/// folklore, and the caveat has to be attached to the number rather than to
/// the surrounding prose.
pub(crate) fn render(verdict: &Verdict) -> String {
    let json =
        serde_json::to_string(verdict).unwrap_or_else(|err| format!("{{\"error\":\"{err}\"}}"));
    let mut out = format!("QUICKTHORN_UI_RESULT {json}\n");
    out.push_str(&format!(
        "acceptance: {} — {} rows of {}, {} events, frame p50 {:.2} ms / p95 {:.2} ms ({}), \
         roundtrip p50 {:.2} ms / p95 {:.2} ms idle, {:.2} ms p95 under scroll\n",
        if verdict.passed { "PASS" } else { "FAIL" },
        verdict.rows_rendered,
        verdict.total,
        verdict.events_received,
        verdict.frame_p50_ms,
        verdict.frame_p95_ms,
        if verdict.timing_enforced {
            "enforced"
        } else {
            "NOT ENFORCED — this host's graphics are not declared trustworthy"
        },
        verdict.roundtrip_p50_ms,
        verdict.roundtrip_p95_ms,
        verdict.roundtrip_under_scroll_p95_ms,
    ));
    for failure in &verdict.failures {
        out.push_str(&format!("  ✗ {failure}\n"));
    }
    out
}

/// Is this an acceptance run?
///
/// The frontend asks rather than being told, so the same built assets serve
/// both an interactive window and a measured run — a separate "acceptance
/// build" would measure something other than what ships.
///
/// Deliberately **not** in `bridge`: that module forwards to core dispatch and
/// nothing else, and its own structural test caught this the moment it was put
/// there. A shell concern belongs beside the shell concern it serves.
#[tauri::command]
pub(crate) fn autorun_requested() -> bool {
    // Only the scroll/R2 acceptance is driven from the frontend. Queue modes
    // run entirely on the Rust side against managed `ShellState`.
    matches!(autorun_mode(), AutorunMode::Acceptance)
}

/// Is this an intro-dismissal autorun (task 8.3)?
///
/// Separate from [`autorun_requested`] rather than folded into it: that
/// query's contract is specifically "run the scroll/R2 scenario", and a
/// frontend that got `true` from it would try to scroll a panel the intro
/// is covering. Two questions, two answers.
#[tauri::command]
pub(crate) fn intro_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::Intro)
}

/// Receive what the frontend's intro autorun actually observed after
/// driving dismissal, print the machine-readable token, and exit.
///
/// Mirrors [`report_acceptance`]: only the frontend can see the outcome, so
/// it reports rather than the shell polling state it has no access to. `ok`
/// means the frontend re-issued `Query::Settings` *after* dismissal and
/// found `first_run_seen = true` on that fresh read — not merely that the
/// dialog closed (`main.tsx`'s `runIntroAutorun` used to report
/// `!introOpen()`, and a settings write that silently failed still leaves
/// the dialog closed, which is exactly the false-positive `INTRO_UI_OK`'s
/// doc comment now warns about).
#[tauri::command]
pub(crate) fn report_intro_result(ok: bool) {
    if ok {
        println!("{INTRO_UI_OK}");
    } else {
        eprintln!(
            "quickthorn-desktop intro autorun: dismissal did not persist first_run_seen (the dialog \
             never closed, the frontend never reached it to drive it, the settings re-query after \
             dismissal could not be answered, or it came back and still showed first_run_seen = \
             false — check the settings store path is writable)"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a theme-cycle live-update autorun (F23 / route 2, Part B)?
///
/// Separate from [`intro_autorun_requested`] and [`autorun_requested`] for
/// the same reason those two are separate from each other: each query's
/// contract is "run exactly this scenario", and a frontend that got `true`
/// from the wrong one would drive the wrong script against a window set up
/// for something else.
#[tauri::command]
pub(crate) fn theme_cycle_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::ThemeCycle)
}

/// Render an optional resolved-theme attribute for the `before=`/`after=`
/// diagnostic and success token — `None` (system mode, no `data-theme`
/// attribute) renders as the literal `"none"` rather than an empty string,
/// so `rg -q 'before=none after=dark'` in the e2e script has something fixed
/// to match rather than an ambiguous gap.
///
/// Pure and free of `tauri::command` so it is testable without a window —
/// same split as `judge` above.
fn format_theme_attr(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "none".to_owned())
}

/// Receive what the frontend's theme-cycle autorun actually observed —
/// `data-theme` immediately before and after driving `execute("ui.theme_cycle")`
/// — print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`themeCycleAutorunSucceeded` in
/// `theme.ts`, unit-tested there) from nothing but those two raw strings: a
/// no-op dispatch, a silently-failed persist, or a re-apply that never ran
/// would all leave `before == after`, which is refused here exactly like a
/// stub handler must be. This module does not re-derive `ok` from `before`/
/// `after` itself — the wire only carries the verdict plus the two values a
/// human or a script needs to see *why*.
#[tauri::command]
pub(crate) fn report_theme_cycle_result(ok: bool, before: Option<String>, after: Option<String>) {
    let before_s = format_theme_attr(&before);
    let after_s = format_theme_attr(&after);
    if ok {
        println!("{THEME_CYCLE_UI_OK} before={before_s} after={after_s}");
    } else {
        eprintln!(
            "quickthorn-desktop theme-cycle autorun: data-theme did not change after \
             execute(\"ui.theme_cycle\") (before={before_s}, after={after_s}) — the dispatch may \
             have failed, or the post-execute re-apply never ran; check the settings store path \
             is writable and that core actually advanced the cycle"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this an overlays product-loop autorun (`QUICKTHORN_UI_AUTORUN=overlays`)?
///
/// Separate from the other `*_autorun_requested` queries for the same
/// reason those are separate from each other: each contract is "run
/// exactly this scenario".
#[tauri::command]
pub(crate) fn overlays_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::Overlays)
}

/// Receive what the frontend's overlays autorun observed — hotlist entry
/// counts immediately before and after the palette pick of `hotlist.add` —
/// print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`overlaysAutorunSucceeded`): a palette
/// that only opened, or an execute that never landed, leaves
/// `before_count == after_count` and is refused here. Opening the dialog
/// alone must never print [`OVERLAYS_UI_OK`].
#[tauri::command]
pub(crate) fn report_overlays_result(ok: bool, before_count: u64, after_count: u64) {
    if ok {
        println!("{OVERLAYS_UI_OK} before={before_count} after={after_count}");
    } else {
        eprintln!(
            "quickthorn-desktop overlays autorun: hotlist did not grow after palette open → \
             hotlist.add (before={before_count}, after={after_count}) — the palette may never \
             have opened, execute(\"hotlist.add\") may have failed, or Query::Hotlist never \
             reflected the add"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a locations-menu product-loop autorun
/// (`QUICKTHORN_UI_AUTORUN=locations-menu`)?
#[tauri::command]
pub(crate) fn locations_menu_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::LocationsMenu)
}

/// Receive what the frontend's locations-menu autorun observed — pane path
/// before the pick, after `locations.open`, and the chosen location root —
/// print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`locationsAutorunSucceeded`): a dialog
/// that only opened, or an open that never navigated, leaves
/// `after_path == before_path` (or unequal to `chosen_root`) and is refused
/// here. Opening the overlay alone must never print [`LOCATIONS_MENU_UI_OK`].
#[tauri::command]
pub(crate) fn report_locations_menu_result(
    ok: bool,
    before_path: String,
    after_path: String,
    chosen_root: String,
) {
    if ok {
        println!(
            "{LOCATIONS_MENU_UI_OK} before={before_path} after={after_path} chosen={chosen_root}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop locations-menu autorun: pane path did not become the chosen location \
             root after panel.drive_menu → locations.open \
             (before={before_path}, after={after_path}, chosen={chosen_root}) — the overlay may \
             never have opened, openLocation may have failed, or Query::Workspace never reflected \
             the navigation"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a Config UI product-loop autorun (`QUICKTHORN_UI_AUTORUN=config-ui`)?
///
/// Separate from every other `*_autorun_requested` query for the reason they
/// are all separate from each other: each contract is "run exactly this
/// scenario", and a frontend answered `true` by the wrong one would drive the
/// wrong script against a window set up for something else.
#[tauri::command]
pub(crate) fn config_ui_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::ConfigUi)
}

/// Receive what the frontend's Config UI autorun observed — the persisted
/// theme before and after a pick made *inside the overlay*, the `data-theme`
/// that pick resolved to, and what a fresh `Query::ResolveChord` answers for
/// the chord the keymap editor rebound — print the machine-readable token,
/// and exit.
///
/// `ok` is decided by the frontend (`configUiAutorunSucceeded` in
/// `frontend/src/overlays/autorun-proof.ts`, unit-tested there); this module
/// does not re-derive it. The wire carries the verdict plus every value a
/// human or a script needs in order to see *why* — an overlay that opened
/// but changed nothing, a settings write that never landed, a re-apply that
/// never ran, or a `RebindKey` the shell accepted without the keymap file
/// ever being written all arrive here as `ok = false` with the failing
/// value visible on the diagnostic line.
#[tauri::command]
pub(crate) fn report_config_ui_result(
    ok: bool,
    theme_before: String,
    theme_after: String,
    theme_attr: Option<String>,
    chord: String,
    command: String,
    resolved_to: Option<String>,
) {
    // Same `None` → `"none"` rendering as the theme-cycle token, and for the
    // same reason: a script grepping this line needs a fixed marker rather
    // than an ambiguous gap. Reused rather than re-spelled.
    let attr = format_theme_attr(&theme_attr);
    let resolved = format_theme_attr(&resolved_to);
    if ok {
        println!(
            "{CONFIG_UI_OK} theme_before={theme_before} theme_after={theme_after} \
             data_theme={attr} chord={chord} command={command} resolves_to={resolved}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop config-ui autorun: the Config UI was not driven to a proven change \
             (theme_before={theme_before}, theme_after={theme_after}, data_theme={attr}, \
             chord={chord}, command={command}, resolves_to={resolved}) — the overlay may never \
             have opened, the theme pick may not have reached the settings store or the DOM, or \
             RebindKey may have been accepted without the keymap file being written; check the \
             settings and keymap store paths are writable"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a viewer product-loop autorun (`QUICKTHORN_UI_AUTORUN=viewer`)?
///
/// Separate from every other `*_autorun_requested` query for the reason they
/// are all separate from each other: each contract is "run exactly this
/// scenario", and a frontend answered `true` by the wrong one would drive the
/// wrong script against a window set up for something else.
#[tauri::command]
pub(crate) fn viewer_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::Viewer)
}

#[tauri::command]
pub(crate) fn context_menu_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::ContextMenu)
}

#[tauri::command]
pub(crate) fn report_context_menu_result(
    ok: bool,
    initial_cursor_path: Option<String>,
    target_path: Option<String>,
    cursor_before_action: Option<String>,
    view_path_after_action: Option<String>,
) {
    let initial = initial_cursor_path.as_deref().unwrap_or("none");
    let target = target_path.as_deref().unwrap_or("none");
    let cursor = cursor_before_action.as_deref().unwrap_or("none");
    let view = view_path_after_action.as_deref().unwrap_or("none");
    if ok {
        println!(
            "{CONTEXT_MENU_OK} initial={initial} target={target} cursor_before_action={cursor} view={view}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop context-menu autorun: production orchestration did not prove cursor-before-action (initial={initial}, target={target}, cursor_before_action={cursor}, view={view})"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Receive what the frontend's viewer autorun observed — payload after open,
/// mode after `view.set_mode` hex, whether close cleared the session, scroll
/// page count, and frame samples — print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`viewerAutorunSucceeded` in
/// `frontend/src/overlays/autorun-proof.ts`, unit-tested there); this module
/// does not re-derive it. Frame percentiles travel on the success line so the
/// relative baseline gate (task 7.x) can compare them later.
#[tauri::command]
pub(crate) fn report_viewer_result(
    ok: bool,
    opened_payload_kind: Option<String>,
    mode_after_switch: Option<String>,
    closed_cleared_session: bool,
    scroll_frame_count: u64,
    scroll_pages: u64,
    frame_ms: Vec<f64>,
) {
    let opened = opened_payload_kind.as_deref().unwrap_or("none");
    let mode = mode_after_switch.as_deref().unwrap_or("none");
    let frame_p50 = percentile(&frame_ms, 50.0);
    let frame_p95 = percentile(&frame_ms, 95.0);
    if ok {
        println!(
            "{VIEWER_UI_OK} opened={opened} mode_after={mode} closed={closed_cleared_session} \
             scroll_pages={scroll_pages} scroll_frames={scroll_frame_count} \
             frame_p50_ms={frame_p50:.2} frame_p95_ms={frame_p95:.2}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop viewer autorun: the viewer was not driven to a proven change \
             (opened={opened}, mode_after={mode}, closed={closed_cleared_session}, \
             scroll_pages={scroll_pages}, scroll_frames={scroll_frame_count}, \
             frame_p50_ms={frame_p50:.2}, frame_p95_ms={frame_p95:.2}) — the overlay may \
             never have opened, View may not have returned a payload, set_mode may not \
             have landed, the scroll segment may have skipped View pages, or close may \
             have left a live session"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a quick-view product-loop autorun (`QUICKTHORN_UI_AUTORUN=quick-view`)?
///
/// Separate from [`viewer_autorun_requested`] and every other
/// `*_autorun_requested` query: each contract is "run exactly this scenario".
#[tauri::command]
pub(crate) fn quick_view_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::QuickView)
}

/// Receive what the frontend's quick-view autorun observed — path after
/// enable, path after cursor move, whether toggle-off yielded
/// `QuickViewDisabled` — print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`quickViewAutorunSucceeded` in
/// `frontend/src/overlays/autorun-proof.ts`, unit-tested there); this module
/// does not re-derive it.
#[tauri::command]
pub(crate) fn report_quick_view_result(
    ok: bool,
    path_after_enable: Option<String>,
    path_after_cursor_move: Option<String>,
    disabled_after_toggle_off: bool,
) {
    let enabled = path_after_enable.as_deref().unwrap_or("none");
    let moved = path_after_cursor_move.as_deref().unwrap_or("none");
    if ok {
        println!(
            "{QUICK_VIEW_UI_OK} path_after_enable={enabled} path_after_move={moved} \
             disabled={disabled_after_toggle_off}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop quick-view autorun: quick-view was not driven to a proven change \
             (path_after_enable={enabled}, path_after_move={moved}, \
             disabled={disabled_after_toggle_off}) — the toggle may never have opened a \
             session, cursor move may not have synced QuickView, or toggle-off may have \
             left a live preview"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Seed the large text fixture the viewer-scroll segment pages through.
///
/// Runs synchronously at setup so the listing already contains the file when
/// the frontend opens. Line count is [`VIEWER_AUTORUN_LARGE_LINES`] — enough
/// for several bounded `Query::View` windows. Idempotent overwrite.
/// Is this a find product-loop autorun (`QUICKTHORN_UI_AUTORUN=find`)?
///
/// Separate from every other `*_autorun_requested` query: each contract is
/// "run exactly this scenario".
#[tauri::command]
pub(crate) fn find_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::Find)
}

/// Receive what the frontend's find autorun observed — hit count after
/// complete, jumped path, cursor after jump, whether cancel cleared the
/// session — print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`findAutorunSucceeded` in
/// `frontend/src/overlays/autorun-proof.ts`, unit-tested there); this module
/// does not re-derive it.
#[tauri::command]
pub(crate) fn report_find_result(
    ok: bool,
    hit_count_after_complete: Option<u64>,
    jumped_hit_path: Option<String>,
    cursor_name_after_jump: Option<String>,
    cancelled_cleared_session: bool,
) {
    let hits = hit_count_after_complete
        .map(|n| n.to_string())
        .unwrap_or_else(|| "none".to_owned());
    let jumped = jumped_hit_path.as_deref().unwrap_or("none");
    let cursor = cursor_name_after_jump.as_deref().unwrap_or("none");
    if ok {
        println!(
            "{FIND_UI_OK} hits={hits} jumped={jumped} cursor={cursor} \
             cancelled={cancelled_cleared_session}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop find autorun: find was not driven to a proven change              (hits={hits}, jumped={jumped}, cursor={cursor},              cancelled={cancelled_cleared_session}) — the overlay may never              have opened, Find may not have completed with hits, jump may not              have landed the cursor, or cancel may have left a live session"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

/// Is this a multi-rename product-loop autorun (`QUICKTHORN_UI_AUTORUN=multi-rename`)?
#[tauri::command]
pub(crate) fn multi_rename_autorun_requested() -> bool {
    matches!(autorun_mode(), AutorunMode::MultiRename)
}

/// Receive what the frontend's multi-rename autorun observed — names after
/// apply/undo from fresh listings, exact global undo ownership, and ordinary
/// reverse-job completion — print the machine-readable token, and exit.
///
/// `ok` is decided by the frontend (`multiRenameAutorunSucceeded` in
/// `frontend/src/overlays/autorun-proof.ts`, unit-tested there); this module
/// does not re-derive it.
#[tauri::command]
pub(crate) fn report_multi_rename_result(
    ok: bool,
    names_after_apply: Option<Vec<String>>,
    names_after_undo: Option<Vec<String>>,
    apply_job_completed: bool,
    global_undo_owned_apply: bool,
    undo_job_completed: bool,
    global_undo_spent: bool,
) {
    let after_apply = names_after_apply
        .as_ref()
        .map(|n| n.join(","))
        .unwrap_or_else(|| "none".to_owned());
    let after_undo = names_after_undo
        .as_ref()
        .map(|n| n.join(","))
        .unwrap_or_else(|| "none".to_owned());
    if ok {
        println!(
            "{MULTI_RENAME_UI_OK} after_apply={after_apply} after_undo={after_undo} \
             apply_done={apply_job_completed} undo_owned={global_undo_owned_apply} \
             undo_done={undo_job_completed} undo_spent={global_undo_spent}"
        );
    } else {
        eprintln!(
            "quickthorn-desktop multi-rename autorun: multi-rename was not driven to a proven change \
             (after_apply={after_apply}, after_undo={after_undo}, \
             apply_done={apply_job_completed}, undo_owned={global_undo_owned_apply}, \
             undo_done={undo_job_completed}, undo_spent={global_undo_spent}) — the overlay may \
             never have opened, global undo may not have belonged to this apply, or the shared \
             undo job may not have restored originals"
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!ok));
}

pub(crate) fn seed_viewer_fixture(root: &std::path::Path) {
    let path = root.join(VIEWER_AUTORUN_LARGE_FILE);
    let mut body = String::with_capacity(VIEWER_AUTORUN_LARGE_LINES * 24);
    for i in 0..VIEWER_AUTORUN_LARGE_LINES {
        // Distinct per-line content so a bug that duplicated one line cannot
        // look like a full window (discriminating fixture).
        body.push_str(&format!("viewer-autorun-line-{i:04}\n"));
    }
    if let Err(err) = std::fs::write(&path, body) {
        eprintln!("viewer autorun: could not seed {}: {err}", path.display());
    }
}

/// Seed the discriminating A/B pair the quick-view autorun enables on and
/// moves between. Distinct basenames *and* distinct bodies so a bug that
/// synced the wrong file (or never re-queried) cannot look green by matching
/// either name alone or identical content. Idempotent overwrite.
pub(crate) fn seed_quickview_fixture(root: &std::path::Path) {
    let pairs = [
        (QUICKVIEW_AUTORUN_FILE_A, "quickview-autorun-body-A\n"),
        (QUICKVIEW_AUTORUN_FILE_B, "quickview-autorun-body-B\n"),
    ];
    for (name, body) in pairs {
        let path = root.join(name);
        if let Err(err) = std::fs::write(&path, body) {
            eprintln!(
                "quick-view autorun: could not seed {}: {err}",
                path.display()
            );
        }
    }
}

pub(crate) fn seed_context_menu_fixture(root: &std::path::Path) {
    let pairs = [
        (CONTEXT_MENU_AUTORUN_FILE_A, "context-menu-autorun-body-A\n"),
        (CONTEXT_MENU_AUTORUN_FILE_B, "context-menu-autorun-body-B\n"),
    ];
    for (name, body) in pairs {
        let path = root.join(name);
        if let Err(err) = std::fs::write(&path, body) {
            eprintln!(
                "context-menu autorun: could not seed {}: {err}",
                path.display()
            );
        }
    }
}

/// Seed the find-autorun fixture tree: a subdirectory with one matching hit
/// and one discriminating decoy. Idempotent overwrite.
pub(crate) fn seed_find_fixture(root: &std::path::Path) {
    let dir = root.join(FIND_AUTORUN_SEED_DIR);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        eprintln!("find autorun: could not create {}: {err}", dir.display());
        return;
    }
    let pairs = [
        (FIND_AUTORUN_TARGET_FILE, "find-autorun-hit-body\n"),
        (FIND_AUTORUN_DECOY_FILE, "find-autorun-decoy-body\n"),
    ];
    for (name, body) in pairs {
        let path = dir.join(name);
        if let Err(err) = std::fs::write(&path, body) {
            eprintln!("find autorun: could not seed {}: {err}", path.display());
        }
    }
}

/// Seed the multi-rename autorun discriminating pair. Distinct basenames and
/// bodies so a wrong-file rename or no-op apply cannot look green. Idempotent.
pub(crate) fn seed_multi_rename_fixture(root: &std::path::Path) {
    let pairs = [
        (MULTI_RENAME_AUTORUN_FILE_A, "multirename-autorun-body-A\n"),
        (MULTI_RENAME_AUTORUN_FILE_B, "multirename-autorun-body-B\n"),
    ];
    for (name, body) in pairs {
        let path = root.join(name);
        if let Err(err) = std::fs::write(&path, body) {
            eprintln!(
                "multi-rename autorun: could not seed {}: {err}",
                path.display()
            );
        }
    }
}

/// Receive the frontend's measurements, judge them, print, and exit.
///
/// Exits the process directly rather than returning: this *is* the run, and
/// the exit code is its whole output contract.
#[tauri::command]
pub(crate) fn report_acceptance(report: Report) {
    let verdict = judge(&report, timing_is_trusted());
    print!("{}", render(&verdict));
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!verdict.passed));
}

/// Fail the run if the frontend never reports.
///
/// The case this catches is the one with no error message: WebKitGTK alive,
/// window never mapped, nothing rendered, nothing said. Without a deadline
/// the process would hang until CI killed it and the log would explain
/// nothing.
pub(crate) fn spawn_watchdog() {
    std::thread::Builder::new()
        .name("quickthorn-acceptance-watchdog".to_owned())
        .spawn(|| {
            std::thread::sleep(report_deadline());
            eprintln!(
                "acceptance: FAIL — no report after {:?}. The window never rendered, or the \
                 frontend could not reach the shell. This is the failure mode that produces no \
                 error of its own.",
                report_deadline()
            );
            if matches!(autorun_mode(), AutorunMode::Connections) {
                if let Err(reason) = crate::connections_autorun::cleanup_fixture_workdir() {
                    eprintln!("acceptance: connections autorun cleanup failed: {reason}");
                }
            }
            std::process::exit(1);
        })
        .map(|_| ())
        .unwrap_or_else(|err| eprintln!("acceptance: could not start the watchdog: {err}"));
}

/// A one-shot probe armed only for scroll/R2 acceptance, with its startup root.
/// The command accepts no path and is inert in an ordinary desktop session.
pub(crate) struct AcceptanceEventProbe(std::sync::Mutex<Option<std::path::PathBuf>>);

impl AcceptanceEventProbe {
    pub(crate) fn new(mode: AutorunMode, root: std::path::PathBuf) -> Self {
        Self(std::sync::Mutex::new(
            matches!(mode, AutorunMode::Acceptance).then_some(root),
        ))
    }

    fn take_root(&self) -> Result<std::path::PathBuf, String> {
        self.0
            .lock()
            .map_err(|err| format!("acceptance probe lock failed: {err}"))?
            .take()
            .ok_or_else(|| "acceptance event probe is not armed or already started".to_owned())
    }
}

/// Begin the event phase after the frontend has finished all idle queries.
#[tauri::command]
pub(crate) fn begin_acceptance_scroll(
    probe: tauri::State<'_, AcceptanceEventProbe>,
) -> Result<(), String> {
    touch_for_events(probe.take_root()?)
}

/// Touch the directory under test so the event path has something to carry.
///
/// Creates and removes one clearly-named file. This is the only thing in the
/// shell that writes, it happens **only** under `QUICKTHORN_UI_AUTORUN`, and it
/// exists because an acceptance run that never changes anything cannot tell a
/// working event path from a silently broken one — which is precisely how
/// FINDING-3 survived a green suite.
fn touch_for_events(root: std::path::PathBuf) -> Result<(), String> {
    std::thread::Builder::new()
        .name("quickthorn-acceptance-touch".to_owned())
        .spawn(move || {
            // Idle sampling has ended; the frontend now measures scroll
            // frames while the real create/remove events pass through core.
            let probe = root.join(".quickthorn-acceptance-probe");
            if let Err(err) = std::fs::write(&probe, b"probe") {
                eprintln!("acceptance: could not touch {} : {err}", probe.display());
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
            let _ = std::fs::remove_file(&probe);
        })
        .map(|_| ())
        .map_err(|err| format!("acceptance: could not start the touch thread: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_desktop_cannot_start_acceptance_probe_writes() {
        use tauri::Manager;
        let root = tempfile::tempdir().expect("fixture root");
        let path = root.path().join(".quickthorn-acceptance-probe");
        std::fs::write(&path, b"untouched").expect("existing sentinel");
        for mode in [AutorunMode::Off, AutorunMode::Viewer, AutorunMode::Queue] {
            let app = tauri::test::mock_builder()
                .manage(AcceptanceEventProbe::new(mode, root.path().to_owned()))
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("mock app");
            assert!(begin_acceptance_scroll(app.state()).is_err());
            assert_eq!(
                std::fs::read(&path).expect("sentinel remains"),
                b"untouched"
            );
        }
    }

    #[test]
    fn acceptance_probe_keeps_its_fixed_startup_root_until_scroll_and_only_once() {
        let root = std::path::PathBuf::from("fixed-acceptance-fixture");
        let probe = AcceptanceEventProbe::new(AutorunMode::Acceptance, root.clone());
        assert_eq!(probe.take_root().expect("scroll starts probe"), root);
        assert!(probe.take_root().is_err(), "cannot restart the writer");
    }

    fn good() -> Report {
        Report {
            rows_rendered: 60,
            total: 20_000,
            events_received: 3,
            frame_ms: vec![10.0; 100],
            roundtrip_ms: vec![1.0; 100],
            roundtrip_under_scroll_ms: vec![30.0; 100],
            resolved_theme: None,
        }
    }

    #[test]
    fn a_healthy_run_passes() {
        let verdict = judge(&good(), true);
        assert!(verdict.passed, "{:?}", verdict.failures);
    }

    #[test]
    fn autorun_mode_parses_known_values() {
        // Isolate from the ambient process env used by other tests / e2e.
        let previous = std::env::var_os(AUTORUN_VAR);
        std::env::remove_var(AUTORUN_VAR);
        assert_eq!(autorun_mode(), AutorunMode::Off);

        std::env::set_var(AUTORUN_VAR, "1");
        assert_eq!(autorun_mode(), AutorunMode::Acceptance);
        assert!(matches!(autorun_mode(), AutorunMode::Acceptance));

        std::env::set_var(AUTORUN_VAR, "queue");
        assert_eq!(autorun_mode(), AutorunMode::Queue);

        std::env::set_var(AUTORUN_VAR, "queue-restart");
        assert_eq!(autorun_mode(), AutorunMode::QueueRestart);

        std::env::set_var(AUTORUN_VAR, "intro");
        assert_eq!(autorun_mode(), AutorunMode::Intro);

        std::env::set_var(AUTORUN_VAR, "theme-cycle");
        assert_eq!(autorun_mode(), AutorunMode::ThemeCycle);

        std::env::set_var(AUTORUN_VAR, "overlays");
        assert_eq!(autorun_mode(), AutorunMode::Overlays);

        std::env::set_var(AUTORUN_VAR, "locations-menu");
        assert_eq!(autorun_mode(), AutorunMode::LocationsMenu);

        std::env::set_var(AUTORUN_VAR, "config-ui");
        assert_eq!(autorun_mode(), AutorunMode::ConfigUi);

        std::env::set_var(AUTORUN_VAR, "viewer");
        assert_eq!(autorun_mode(), AutorunMode::Viewer);

        std::env::set_var(AUTORUN_VAR, "quick-view");
        assert_eq!(autorun_mode(), AutorunMode::QuickView);

        std::env::set_var(AUTORUN_VAR, "find");
        assert_eq!(autorun_mode(), AutorunMode::Find);

        std::env::set_var(AUTORUN_VAR, "multi-rename");
        assert_eq!(autorun_mode(), AutorunMode::MultiRename);

        std::env::set_var(AUTORUN_VAR, "connections");
        assert_eq!(autorun_mode(), AutorunMode::Connections);

        std::env::set_var(AUTORUN_VAR, "listing-stall");
        assert_eq!(autorun_mode(), AutorunMode::ListingStall);

        std::env::set_var(AUTORUN_VAR, "nope");
        assert_eq!(autorun_mode(), AutorunMode::Off);

        match previous {
            Some(value) => std::env::set_var(AUTORUN_VAR, value),
            None => std::env::remove_var(AUTORUN_VAR),
        }
    }

    /// Task 2.4: the large scroll fixture's line count comes from the seed
    /// constant, not a brief-typed number — so a drift between seed and
    /// expected page budget cannot silently pass.
    #[test]
    fn seed_viewer_fixture_writes_the_configured_line_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_viewer_fixture(dir.path());
        let path = dir.path().join(VIEWER_AUTORUN_LARGE_FILE);
        let body = std::fs::read_to_string(&path).expect("seeded file must exist");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(
            lines.len(),
            VIEWER_AUTORUN_LARGE_LINES,
            "seed must write exactly VIEWER_AUTORUN_LARGE_LINES lines"
        );
        // Discriminating: first ≠ last so a duplicate-line bug cannot match
        // a length-only check.
        assert_ne!(lines.first(), lines.last());
        assert!(lines[0].contains("viewer-autorun-line-0000"));
        assert!(lines.last().is_some_and(|l| l.contains(&format!(
            "viewer-autorun-line-{:04}",
            VIEWER_AUTORUN_LARGE_LINES - 1
        ))));
    }

    #[test]
    fn context_menu_fixture_has_two_discriminating_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_context_menu_fixture(dir.path());
        let a = std::fs::read_to_string(dir.path().join(CONTEXT_MENU_AUTORUN_FILE_A))
            .expect("fixture A");
        let b = std::fs::read_to_string(dir.path().join(CONTEXT_MENU_AUTORUN_FILE_B))
            .expect("fixture B");
        assert_ne!(CONTEXT_MENU_AUTORUN_FILE_A, CONTEXT_MENU_AUTORUN_FILE_B);
        assert_ne!(a, b);
    }

    /// Task 3.3: A and B fixtures differ in both basename and body so a
    /// cursor-sync bug cannot pass against identical candidates.
    #[test]
    fn seed_quickview_fixture_writes_discriminating_pair() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_quickview_fixture(dir.path());
        let a = std::fs::read_to_string(dir.path().join(QUICKVIEW_AUTORUN_FILE_A))
            .expect("file A must exist");
        let b = std::fs::read_to_string(dir.path().join(QUICKVIEW_AUTORUN_FILE_B))
            .expect("file B must exist");
        assert_ne!(QUICKVIEW_AUTORUN_FILE_A, QUICKVIEW_AUTORUN_FILE_B);
        assert_ne!(a, b, "bodies must differ so path-only bugs are visible");
        assert!(a.contains("quickview-autorun-body-A"));
        assert!(b.contains("quickview-autorun-body-B"));
    }

    #[test]
    fn seed_find_fixture_writes_hit_and_decoy() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_find_fixture(dir.path());
        let seed = dir.path().join(FIND_AUTORUN_SEED_DIR);
        let hit = seed.join(FIND_AUTORUN_TARGET_FILE);
        let decoy = seed.join(FIND_AUTORUN_DECOY_FILE);
        let hit_body = std::fs::read_to_string(&hit).expect("hit must exist");
        let decoy_body = std::fs::read_to_string(&decoy).expect("decoy must exist");
        assert!(hit_body.contains("find-autorun-hit-body"));
        assert!(decoy_body.contains("find-autorun-decoy-body"));
        // Discriminating: names and bodies differ so a wrong-file jump cannot
        // look green by matching either alone.
        assert_ne!(FIND_AUTORUN_TARGET_FILE, FIND_AUTORUN_DECOY_FILE);
        assert_ne!(hit_body, decoy_body);
    }

    #[test]
    fn seed_multi_rename_fixture_writes_discriminating_pair() {
        let dir = tempfile::tempdir().expect("tempdir");
        seed_multi_rename_fixture(dir.path());
        let a = std::fs::read_to_string(dir.path().join(MULTI_RENAME_AUTORUN_FILE_A))
            .expect("file A must exist");
        let b = std::fs::read_to_string(dir.path().join(MULTI_RENAME_AUTORUN_FILE_B))
            .expect("file B must exist");
        assert_ne!(MULTI_RENAME_AUTORUN_FILE_A, MULTI_RENAME_AUTORUN_FILE_B);
        assert_ne!(a, b, "bodies must differ so path-only bugs are visible");
        assert!(a.contains("multirename-autorun-body-A"));
        assert!(b.contains("multirename-autorun-body-B"));
    }

    /// F23 / route 2 (Part B): `report_theme_cycle_result`'s wire format for
    /// the before/after attribute values — this is what the e2e script greps
    /// for a value it can pin exactly, so `None` must render as a fixed,
    /// distinguishable token rather than an empty string a regex could
    /// mistake for "missing".
    #[test]
    fn format_theme_attr_renders_none_and_some_distinctly() {
        assert_eq!(format_theme_attr(&None), "none");
        assert_eq!(format_theme_attr(&Some("dark".to_owned())), "dark");
        // "none" is not a legal theme name (see `theme.ts`'s EXPLICIT_THEMES /
        // `ThemeAttribute`), so a real `Some("none")` — which should never
        // happen, but a wire format must not coincide with its own no-value
        // marker — is still distinguishable in the surrounding `before=`/
        // `after=` text since only the `None` arm takes this string literal.
        assert_ne!(
            format_theme_attr(&None),
            format_theme_attr(&Some("night-quickthorn".to_owned()))
        );
    }

    /// Task 8.5, and the WebKitGTK failure this whole module exists for.
    #[test]
    fn a_shell_that_rendered_nothing_fails() {
        let verdict = judge(
            &Report {
                rows_rendered: 0,
                ..good()
            },
            false,
        );
        assert!(!verdict.passed);
        assert!(verdict.failures.iter().any(|f| f.contains("no rows")));
    }

    /// A window that rendered *something* but not a full window is a broken
    /// panel, not a small directory.
    #[test]
    fn a_partially_filled_window_fails() {
        let verdict = judge(
            &Report {
                rows_rendered: 3,
                total: 20_000,
                ..good()
            },
            false,
        );
        assert!(!verdict.passed);
        assert!(verdict.failures.iter().any(|f| f.contains("not full")));
    }

    /// A genuinely small directory must not be judged as a broken panel.
    #[test]
    fn a_small_directory_rendered_whole_passes() {
        let verdict = judge(
            &Report {
                rows_rendered: 4,
                total: 4,
                ..good()
            },
            false,
        );
        assert!(verdict.passed, "{:?}", verdict.failures);
    }

    /// FINDING-3's class, made into a gate.
    #[test]
    fn a_frontend_that_heard_no_events_fails() {
        let verdict = judge(
            &Report {
                events_received: 0,
                ..good()
            },
            false,
        );
        assert!(!verdict.passed);
        assert!(verdict.failures.iter().any(|f| f.contains("capability")));
    }

    /// R2 is enforced on every host: it is IPC cost, not graphics, so a
    /// software renderer has no excuse for it.
    #[test]
    fn a_slow_roundtrip_fails_even_on_an_untrusted_host() {
        let verdict = judge(
            &Report {
                roundtrip_ms: vec![50.0; 100],
                ..good()
            },
            false,
        );
        assert!(!verdict.passed);
        assert!(verdict.failures.iter().any(|f| f.contains("R2")));
    }

    /// Tasks 8.3 and 8.4: the same slow frames pass untrusted and fail
    /// trusted, and the verdict says which it was.
    #[test]
    fn slow_frames_are_enforced_only_where_timing_is_trusted() {
        let slow = Report {
            frame_ms: vec![100.0; 100],
            ..good()
        };

        let untrusted = judge(&slow, false);
        assert!(
            untrusted.passed,
            "a software renderer must not redden the build: {:?}",
            untrusted.failures
        );
        assert!(!untrusted.timing_enforced);
        assert!(untrusted.frame_p95_ms > 16.0, "…but it is still measured");

        let trusted = judge(&slow, true);
        assert!(!trusted.passed);
        assert!(trusted.failures.iter().any(|f| f.contains("60 fps")));
    }

    /// Task 8.4: the caveat travels with the number, not beside it.
    #[test]
    fn the_rendered_output_labels_unenforced_timings() {
        let text = render(&judge(&good(), false));
        assert!(
            text.contains("QUICKTHORN_UI_RESULT"),
            "must be machine-readable"
        );
        assert!(
            text.contains("NOT ENFORCED"),
            "an untrusted host must say so where the number is printed: {text}"
        );
        assert!(
            text.contains("\"timing_enforced\":false"),
            "and in the machine-readable payload too: {text}"
        );
    }

    #[test]
    fn a_run_with_no_measurements_fails_rather_than_reporting_zeros() {
        let verdict = judge(
            &Report {
                frame_ms: Vec::new(),
                roundtrip_ms: Vec::new(),
                ..good()
            },
            false,
        );
        assert!(!verdict.passed);
        assert!(verdict.failures.iter().any(|f| f.contains("no frames")));
        assert!(verdict
            .failures
            .iter()
            .any(|f| f.contains("no windowed queries")));
    }

    /// Contention is reported, never enforced: a 30 ms contended roundtrip
    /// sits in `good()` and must not fail anything.
    #[test]
    fn a_slow_contended_roundtrip_is_reported_but_never_gates() {
        let verdict = judge(&good(), true);
        assert!(verdict.passed, "{:?}", verdict.failures);
        assert!(
            verdict.roundtrip_under_scroll_p95_ms > 16.0,
            "the contended figure must still be reported: {verdict:?}"
        );
        assert!(render(&verdict).contains("under scroll"));
    }

    #[test]
    fn percentiles_are_ordered_and_survive_an_empty_sample() {
        assert_eq!(percentile(&[], 95.0), 0.0);
        let samples = vec![1.0, 2.0, 3.0, 4.0, 100.0];
        assert!(percentile(&samples, 50.0) <= percentile(&samples, 95.0));
    }

    /// F23 / route 1: the theme e2e script sets `ui.theme` via `quickthorn-cli`,
    /// launches the desktop against that store, and greps the rendered
    /// output for what `data-theme` actually resolved to. That only works if
    /// the value survives `judge` into `Verdict` and `render` prints it —
    /// this guards both hops with a value ("night-quickthorn") that differs from
    /// every other string already in `good()`'s fixture, so a `judge` that
    /// dropped or overwrote the field would be caught rather than coincide.
    #[test]
    fn resolved_theme_travels_from_report_to_the_rendered_output() {
        let verdict = judge(
            &Report {
                resolved_theme: Some("night-quickthorn".to_owned()),
                ..good()
            },
            true,
        );
        assert_eq!(verdict.resolved_theme.as_deref(), Some("night-quickthorn"));
        assert!(
            render(&verdict).contains("night-quickthorn"),
            "the rendered line must carry the resolved theme so a script can grep it"
        );
    }

    /// System mode resolves to no `data-theme` attribute at all — the report
    /// carries `None`, not the string `"system"` or `"null"`, and that must
    /// still travel through `judge` unchanged rather than being coerced into
    /// a truthy placeholder.
    #[test]
    fn a_system_theme_reports_no_attribute() {
        let verdict = judge(
            &Report {
                resolved_theme: None,
                ..good()
            },
            true,
        );
        assert_eq!(verdict.resolved_theme, None);
    }
}
