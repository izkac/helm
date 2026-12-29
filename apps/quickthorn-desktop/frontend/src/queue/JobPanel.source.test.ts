import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./JobPanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
/** History rows live in their own component since history-tab-improvements task 6.2. */
const historyTab = readFileSync(new URL("./HistoryTab.tsx", import.meta.url), "utf8");

/**
 * Task 4.2 — the drawer replaces `JobPanel.tsx`'s flat list with sticky
 * Active/History tabs. Source-inspecting because Vitest here runs in
 * `environment: node` and cannot render `.tsx` (see `ActivityBand.source.
 * test.ts`/`ActivityRow.source.test.ts` for the house pattern this follows).
 */
describe("drawer — one authority per decision, no re-derived rule", () => {
  it("lays out every row's controls through the fixed three-slot contract, not a hand-rolled list", () => {
    expect(component).toContain("actionSlots(");
  });

  it("guards every addressed control's activation against a mid-gesture regroup", () => {
    expect(component).toContain("resolveActivation(");
  });

  it("derives the attention summary from the shared, tested module rather than a local count", () => {
    expect(component).toContain("attentionCount(");
    expect(component).toContain("firstAttentionJobId(");
  });

  it("presents History rows through the shared, tested module rather than a second copy of the wording", () => {
    expect(component).toContain("<HistoryTab");
    expect(historyTab).toContain("historyRowPresentation(");
  });

  it("resolves stable focus/scroll anchors through the shared, tested module", () => {
    expect(component).toContain("resolveDrawerAnchor(");
  });

  it("pages Active and History through bounded Query::QueueWindow constants, not an ad hoc number", () => {
    expect(component).toContain("ACTIVE_PAGE_SIZE");
    expect(component).toContain("HISTORY_PAGE_SIZE");
  });
});

describe("drawer — sticky Active/History tabs", () => {
  it("exposes two tabs with the ARIA tab contract", () => {
    const tabButtons = component.match(/role="tab"/g) ?? [];
    expect(tabButtons).toHaveLength(2);
    expect(component).toContain("aria-selected={tab() ===");
  });

  it("keeps the header (tabs, attention summary, collapse) outside the scrolling body — a flex split, not position:sticky", () => {
    expect(styles).toMatch(/\.job-panel\s*\{[^}]*display:\s*flex;[^}]*flex-direction:\s*column;/s);
    expect(styles).toMatch(/\.job-panel__header\s*\{[^}]*flex:\s*0 0 auto;/s);
    expect(styles).toMatch(/\.job-panel__body\s*\{[^}]*flex:\s*1 1 auto;[^}]*overflow:\s*auto;/s);
  });

  it("preserves the id the band's Queue toggle addresses via aria-controls", () => {
    expect(component).toContain('id="job-panel"');
  });
});

describe("drawer — opens at the top of Active, never mid-history, and never auto-switches tabs", () => {
  it("defaults the local tab signal to Active", () => {
    expect(component).toContain('createSignal<QueueView>("Active")');
  });

  it("loads both windows fresh on mount (the outer <Show> unmounts the whole subtree on close, so this always re-runs on reopen)", () => {
    const mountBody = component.slice(component.indexOf("onMount("), component.indexOf("onMount(") + 300);
    expect(mountBody).toContain('onLoadWindow("Active", 0, ACTIVE_PAGE_SIZE)');
    expect(mountBody).toContain('onLoadWindow("History", 0, HISTORY_PAGE_SIZE)');
  });

  it("never calls setTab from inside a reactive effect keyed on job/queue data — only from explicit user clicks", () => {
    const setTabCalls = component.match(/setTab\([^)]*\)/g) ?? [];
    expect(setTabCalls.length).toBeGreaterThan(0);
    for (const call of setTabCalls) {
      // Every call is a literal tab id (from a click handler) or the
      // attention jump's job-derived target — never a bare job/queue count.
      expect(call).not.toMatch(/setTab\(props\.(jobs|queueSummary)/);
    }
    // No createEffect body in this file calls setTab at all — the guard
    // that finishing the last job cannot flip tabs automatically.
    const effectBodies = [...component.matchAll(/createEffect\(\(\) => \{([\s\S]*?)\n  \}\);/g)].map((m) => m[1]);
    for (const body of effectBodies) {
      expect(body).not.toContain("setTab(");
    }
  });
});

describe("drawer — Active rows carry a track for every unfinished job", () => {
  it("renders a track from the same pure track/label rules the band uses", () => {
    expect(component).toContain("trackLabelText(");
    expect(component).toContain("track(");
  });

  it("never renders an Active row for a job without a track element", () => {
    const activeRowBody = component.slice(
      component.indexOf("function ActiveRow"),
      component.indexOf("export function JobPanel"),
    );
    expect(activeRowBody).toContain("job-panel__track");
  });
});

describe("drawer — History rows have no full progress controls", () => {
  it("HistoryRow renders only a Details action, never Pause/Resume/Cancel", () => {
    const historyRowBody = historyTab.slice(
      historyTab.indexOf("function HistoryRow"),
      historyTab.indexOf("export function HistoryTab"),
    );
    expect(historyRowBody).toContain('data-action="details"');
    expect(historyRowBody).not.toMatch(/data-action="(pause|resume|resumeRecovered|cancel)"/);
  });
});

describe("drawer — empty Active state", () => {
  it("says 'No active operations' and links to History without switching tabs on its own", () => {
    expect(component).toContain("No active operations");
    const emptyStateBody = component.slice(
      component.indexOf("No active operations") - 200,
      component.indexOf("No active operations") + 400,
    );
    expect(emptyStateBody).toContain('setTab("History")');
  });
});

describe("drawer — Part A attention token, used on this surface", () => {
  it("marks the attention row/state through the shared isAttentionState helper, not a re-derived check", () => {
    expect(component).toContain("isAttentionState(");
  });

  it("base.css paints the attention row/state/track from --attention, never a literal", () => {
    expect(styles).toMatch(/\.job-panel__row--attention\s*\{[^}]*var\(--attention\)/s);
    expect(styles).toMatch(/\.job-panel__state--attention\s*\{[^}]*color:\s*var\(--attention\);/s);
    expect(styles).toMatch(/\.job-panel__track--attention[^{]*\{[^}]*var\(--attention\)/s);
  });
});

describe("drawer — main.tsx wiring", () => {
  it("feeds the drawer bounded QueueWindow state from the store, not the flat Query::Jobs list alone", () => {
    const jobPanelUsage = shell.slice(shell.indexOf("<JobPanel"), shell.indexOf("<ActivityRow"));
    expect(jobPanelUsage).toContain('activeWindow={queue.queueWindow("Active")()}');
    expect(jobPanelUsage).toContain('historyWindow={queue.queueWindow("History")()}');
    expect(jobPanelUsage).toContain("onLoadWindow=");
  });

  it("wires History's Retry and Show actions to the store, and reports refusals and missing paths on the status line", () => {
    const jobPanelUsage = shell.slice(shell.indexOf("<JobPanel"), shell.indexOf("<ActivityRow"));
    const retry = jobPanelUsage.slice(jobPanelUsage.indexOf("onRetryFailed="), jobPanelUsage.indexOf("onRevealJobPath="));
    expect(retry).toContain("queue.retryFailed(jobId)");
    expect(retry).toContain("retryOutcomeMessage(");
    expect(retry).toContain("setMessage(");
    const reveal = jobPanelUsage.slice(jobPanelUsage.indexOf("onRevealJobPath="));
    expect(reveal).toContain("queue.revealJobPath(jobId, which)");
    expect(reveal).toContain("revealMessage(");
    // The panes show the revealed folder only after the workspace is re-read.
    expect(reveal).toContain("refetch()");
    expect(jobPanelUsage).toContain("lookupJob={(id) => queue.job(id)()}");
    expect(jobPanelUsage).toContain("queue.refreshJob(id)");
  });
});

/**
 * Task 4.3 fix round 2 — empty Pause/Review must occupy a grid column so
 * Cancel does not shift left, and activation must capture the pointer plus
 * the live job id so a regroup cannot retarget the gesture.
 */
function drawerRowActionBody(): string {
  return component.slice(component.indexOf("function RowActionButton"), component.indexOf("function ActiveRow"));
}

function drawerActiveRowBody(): string {
  return component.slice(component.indexOf("function ActiveRow"), component.indexOf("export function JobPanel"));
}

describe("drawer — three slots on screen, including empty", () => {
  it("ActiveRow mounts slot 0, 1 and 2 in that order so Details sits in the action cluster", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("resolvedSlots()[0]");
    expect(activeRow).toContain("resolvedSlots()[1]");
    expect(activeRow).toContain("resolvedSlots()[2]");
    expect(activeRow.indexOf("resolvedSlots()[0]")).toBeLessThan(activeRow.indexOf("resolvedSlots()[1]"));
    expect(activeRow.indexOf("resolvedSlots()[1]")).toBeLessThan(activeRow.indexOf("resolvedSlots()[2]"));
  });

  it("renders an empty middle cell instead of omitting the slot", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).toContain('kind === "empty"');
    expect(rowAction).toContain("job-panel__slot-empty");
    expect(rowAction).toContain('aria-hidden="true"');
  });

  it("does not wrap every slot in Show-when-action, which drops empty and Details", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).not.toMatch(/<Show when=\{action\(\)\}>/);
  });

  it("puts a labelled Details control in slot 0 of the action cluster", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).toContain('data-action="details"');
    expect(rowAction).toContain("onOpenDetails");
    expect(rowAction).toMatch(/>Details</);
  });

  it("lays the three slots on a three-column grid that keeps an empty column occupying space", () => {
    expect(styles).toMatch(
      /\.job-panel__actions\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*repeat\(3,/s,
    );
    expect(styles).toMatch(/\.job-panel__slot-empty\s*\{/);
    expect(styles).not.toMatch(/\.job-panel__slot-empty[^{]*\{[^}]*display:\s*none/);
  });
});

describe("drawer — identity-safe activation is a real gesture", () => {
  it("calls setPointerCapture on pointer-down so a regroup cannot retarget the same pointer onto a different row", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).toContain("setPointerCapture");
  });

  it("stores the live job occupying the slot at pointer-down and Enter/Space keydown", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).toMatch(/onPointerDown[\s\S]*captured\s*=\s*props\.getCurrentJobId\(\)/);
    expect(rowAction).toMatch(/onKeyDown[\s\S]*(Enter|Space)[\s\S]*captured\s*=\s*props\.getCurrentJobId\(\)/);
  });

  it("dispatches the captured id into onJobAction, never the render-time props.jobId", () => {
    const rowAction = drawerRowActionBody();
    expect(rowAction).toMatch(/onJobAction\(\s*captured/);
    expect(rowAction).not.toMatch(/onJobAction\(\s*props\.jobId/);
  });

  it("keys Active rows by index so the same row element can hold a different job after regroup", () => {
    const listBody = component.slice(component.indexOf("<ul class=\"job-panel__list\">"), component.indexOf("Load more"));
    expect(listBody).toContain("<Index");
    expect(listBody).not.toMatch(/<For each=\{activeIds\(\)\}/);
  });
});

describe("drawer — Details addresses the job without stealing pane focus", () => {
  it("takes an incoming focusJobId from the caller", () => {
    expect(component).toContain("focusJobId");
    expect(shell).toContain("panelFocusJobId");
  });

  it("only calls .focus() when pendingFocus is set or the active element is already inside #job-panel", () => {
    expect(component).toContain("pendingFocus");
    expect(component).toContain('getElementById("job-panel")');
    expect(component).toContain("document.activeElement");
    expect(component).toContain(".contains(");
  });
});

describe("drawer — pending/refusal is reported beside the addressed operation", () => {
  it("takes pendingActions through JobPanelProps and shows pending plus the error line on Active rows", () => {
    expect(component).toContain("pendingActions");
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("job-panel__error");
    const rowAction = drawerRowActionBody();
    expect(rowAction).toContain("pending");
  });
});

describe("drawer — destination is the route, not the conflict target", () => {
  it("reads destination through routeDestination, never destinationSummary", () => {
    expect(component).toContain("routeDestination(");
    expect(component).not.toContain("destinationSummary(");
  });

  it("fetches TransferDetail per visible row rather than a 50-wide burst", () => {
    expect(component).toContain("onNeedTransferDetail");
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("onNeedTransferDetail");
  });
});

describe("drawer — running rows show current file, speed and ETA", () => {
  it("ActiveRow renders currentFile and speedEta from rowPresentation", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("rowPresentation(");
    expect(activeRow).toContain("currentFile");
    expect(activeRow).toContain("speedEta");
  });
});

describe("drawer — attention jump can land on History", () => {
  it("HistoryRow registers a focusable row the same way ActiveRow does", () => {
    const historyRow = historyTab.slice(
      historyTab.indexOf("function HistoryRow"),
      historyTab.indexOf("export function HistoryTab"),
    );
    expect(historyRow).toContain("registerRow");
    expect(historyRow).toContain("tabindex={");
  });
});

/**
 * Task 8.1 — Active and History rows show the same shared prose title
 * (`operationTitle.ts`) the band and details dialog use, instead of the
 * bare `` `${verb} job ${id}` `` wire text.
 */
describe("drawer — one shared prose title, not an inline wire shorthand", () => {
  it("derives ActiveRow's title through the shared operationTitle helper, and History's through historyRow.ts", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("operationTitle(");
    // History rows are finished work: a past-tense sentence from the job
    // itself ("Copied 214 files"), shared through `historyRow.ts`.
    expect(historyTab).toContain("historyRowPresentation(");
  });

  it("keeps every row's accessible name carrying the job, even though the visible text is now prose", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toMatch(/job-panel__title[\s\S]{0,200}aria-label=\{`[^`]*\$\{currentJob\(\)\.id\}[^`]*`\}/);
    // A History row is a group named by its own title and status elements, whose ids carry the job id.
    expect(historyTab).toContain("aria-labelledby={`${titleId()} ${statusId()}`}");
    expect(historyTab).toContain("`history-row-${props.job.id}-title`");
  });
});

describe("drawer — progress is a named widget", () => {
  it("Active tracks are progressbars with min/max, valuetext, and an operation name — not aria-hidden", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain('role="progressbar"');
    expect(activeRow).toContain("aria-valuemin={0}");
    expect(activeRow).toContain("aria-valuemax={100}");
    expect(activeRow).toContain("aria-valuenow");
    expect(activeRow).toContain("aria-valuetext");
    expect(activeRow).toContain("aria-label");
    expect(activeRow).not.toMatch(/class="job-panel__track"[\s\S]*aria-hidden="true"/);
    expect(activeRow).toContain("Not started");
    expect(activeRow).toContain("Indeterminate");
  });
});

/**
 * Task 8.3 — rebuild the expanded drawer to `operations-queue.png`:
 * Operations header with count chips, an operation icon per row, title
 * stacked over state, a centred track percentage, an amber attention
 * accent, and a footer carrying state counts beside Undo.
 */
describe("drawer — header names the surface and chips its counts (task 8.3)", () => {
  it("shows a visible 'Operations' heading, not only the aside's aria-label", () => {
    const header = component.slice(component.indexOf('class="job-panel__header"'), component.indexOf('class="job-panel__body"'));
    expect(header).toContain("Operations");
    expect(header).toContain("job-panel__heading");
  });

  it("wraps each tab's count in its own chip element", () => {
    const header = component.slice(component.indexOf('class="job-panel__header"'), component.indexOf('class="job-panel__body"'));
    const chips = header.match(/job-panel__tab-count/g) ?? [];
    expect(chips.length).toBeGreaterThanOrEqual(2);
  });
});

describe("drawer — Active rows carry an operation icon and a stacked title/state (task 8.3)", () => {
  it("renders a per-row operation glyph through the shared operationIcon helper", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("operationIcon(");
  });

  it("stacks the title above the state, not a side-by-side pair", () => {
    const activeRow = drawerActiveRowBody();
    expect(activeRow).toContain("job-panel__title-state");
  });
});

describe("drawer — the track percentage is centred in the track well, not a trailing label (task 8.3)", () => {
  it("wraps the track and its percent label in one positioned element", () => {
    const activeRow = drawerActiveRowBody();
    const wrapStart = activeRow.indexOf('class="job-panel__track-wrap"');
    expect(wrapStart).toBeGreaterThan(-1);
    const bytesAt = activeRow.indexOf("job-panel__bytes");
    const wrapBody = activeRow.slice(wrapStart, bytesAt);
    expect(wrapBody).toContain('role="progressbar"');
    expect(wrapBody).toContain("job-panel__track-label");
  });

  it("centres the label over the track via CSS, not by nesting text inside the fill", () => {
    expect(styles).toMatch(/\.job-panel__track-wrap\s*\{[^}]*position:\s*relative;/s);
    expect(styles).toMatch(/\.job-panel__track-label\s*\{[^}]*position:\s*absolute;[^}]*justify-content:\s*center;/s);
  });
});

describe("drawer — attention row keeps an accent stripe as well as the tint (task 8.3)", () => {
  it("gives the attention row a left border accent from the shared --attention token", () => {
    expect(styles).toMatch(/\.job-panel__row--attention\s*\{[^}]*border-inline-start:[^;]*var\(--attention\)/s);
  });
});

describe("drawer — footer carries state counts beside the one global Undo (task 8.3)", () => {
  it("renders a footer with the state counts summary and an Undo control, addressing the same global action", () => {
    expect(component).toContain("job-panel__footer");
    expect(component).toContain("stateCountsSummary(");
    expect(component).toContain("undoPresentation(");
    expect(component).toContain("canActivateUndo(");
  });

  it("takes undo/onUndo through JobPanelProps rather than inventing a second undo concept", () => {
    expect(component).toMatch(/undo:\s*UndoInfo\s*\|\s*undefined/);
    expect(component).toContain("onUndo: () => void");
  });

  it("main.tsx feeds the drawer the same undo signal and handler as the band", () => {
    const jobPanelUsage = shell.slice(shell.indexOf("<JobPanel"), shell.indexOf("<ActivityRow"));
    expect(jobPanelUsage).toMatch(/undo=\{queue\.undo\(\)\}/);
    expect(jobPanelUsage).toContain("onUndo=");
  });
});
