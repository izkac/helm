import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./ActivityRow.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

/**
 * Task 4.1 — the band replaces `ActivityRow.tsx`'s presentation. Source-
 * inspecting because Vitest here runs in `environment: node` and cannot
 * render `.tsx` (see `ActivityRow.source.test.ts` for the house pattern this
 * follows). This file is new in this session (not guarded); the pre-existing
 * `ActivityRow.source.test.ts` is guarded and covers what still holds
 * (outer row/undo shape, toggle contract, focus/hover, shrinkable layout) —
 * this file adds the new band-specific structural facts task 4.1 needs.
 */
describe("activity band — one authority, no re-derived priority", () => {
  it("reads the mode/target from the engine's QueueSummary via bandSelectionFromSummary", () => {
    expect(component).toContain("bandSelectionFromSummary(");
  });

  it("never re-derives targeting from the retired aggregate/single-target model", () => {
    expect(component).not.toContain("aggregateProgress");
    expect(component).not.toContain("activityStripTarget(");
  });

  it("lays out fixed action slots through actionSlots, not a hand-rolled control list", () => {
    expect(component).toContain("actionSlots(");
  });

  it("guards every addressed control's activation against a mid-gesture regroup", () => {
    expect(component).toContain("resolveActivation(");
  });

  it("renders truthful per-row text through bandText's pure helpers", () => {
    expect(component).toContain("rowPresentation(");
    expect(component).toContain("OVERALL_TRACK_LABEL");
  });
});

describe("activity band — Queue and Details are separate targets", () => {
  it("keeps exactly one Queue/History disclosure button carrying the panel-toggle contract", () => {
    const queueToggleMatches = component.match(/aria-controls="job-panel"/g) ?? [];
    expect(queueToggleMatches).toHaveLength(1);
    expect(component).toContain("aria-expanded={props.panelOpen}");
    expect(component).toContain("props.onTogglePanel()");
  });

  it("gives every row's Details a separate button that never also toggles the drawer", () => {
    // Details buttons are addressed by job id and call a distinct callback —
    // they must not carry the Queue toggle's aria-controls/aria-expanded pair.
    expect(component).toContain("onOpenDetails(");
    const detailsButtonPattern =
      /<button[^>]*data-action="details"[^>]*>[\s\S]{0,200}?<\/button>/g;
    const detailsButtons = component.match(detailsButtonPattern) ?? [];
    expect(detailsButtons.length).toBeGreaterThan(0);
    for (const button of detailsButtons) {
      expect(button).not.toContain('aria-controls="job-panel"');
    }
  });

  it("never makes the progress region itself a clickable whole-row toggle", () => {
    // The defect this unit retires: today's `activity-row__progress` is a
    // `<button>` that toggles the panel on any click inside it. The new
    // band's progress region is a plain container; only named, addressed
    // controls (Queue toggle, Details, Pause/Resume/Review/Cancel) are
    // buttons.
    expect(component).not.toMatch(/<button[^>]*\bclass="activity-row__progress"/);
  });
});

describe("activity band — absent current filename degrades honestly", () => {
  it("never renders an invented placeholder for a missing current file", () => {
    expect(component).not.toMatch(/Reading file|Loading file|Fetching file|Scanning file/i);
  });

  it("reserves the current-file line's height so a missing filename cannot shift the row", () => {
    expect(styles).toMatch(/\.activity-row__current-file\s*\{[^}]*min-height:[^}]*\}/s);
  });
});

describe("activity band — Overall label", () => {
  it("labels the single-mode compact track Overall, not a generic 'Progress'", () => {
    expect(component).toContain("{OVERALL_TRACK_LABEL}");
  });
});

/**
 * Task 4.1 fix brief, gap 1 — a two-mode band's running row must show
 * measured speed and estimated time, same as single mode. The previous round
 * fetched `Query::TransferDetail` only for the single-mode job; this closes
 * that by fetching it for both jobs a two-mode band names, and rendering the
 * result through the same speed/ETA text CompactRow shares with SingleRow.
 */
describe("activity band — two-mode rows carry measured speed and ETA", () => {
  it("fetches Query::TransferDetail through one bounded helper, not a per-mode special case", () => {
    // `transferDetailIds` (bandSelection.ts) is the single, pure, tested
    // source of which job ids need Query::TransferDetail — at most two, for
    // single and two mode only. The component effect just iterates it.
    expect(component).toContain("transferDetailIds(");
  });

  it("CompactRow (shared by two/many mode) renders the speed/ETA text when an Observation is present", () => {
    const compactRowBody = component.slice(
      component.indexOf("function CompactRow"),
      component.indexOf("function TwoRows"),
    );
    expect(compactRowBody).toContain("activity-row__speed-eta");
    expect(compactRowBody).toContain("speedEta");
  });

  it("passes the fetched Observation into CompactRow's presentation, not undefined", () => {
    const twoRowsBody = component.slice(
      component.indexOf("function TwoRows"),
      component.indexOf("function ManyRow"),
    );
    // TwoRows must read from the band's `observation` accessor per job id —
    // a bare `undefined` here would silently keep the gap open.
    expect(twoRowsBody).toContain("observation");
    expect(twoRowsBody).not.toMatch(/rowPresentation\([^)]*undefined/);
  });
});

/**
 * Task 4.1 fix brief, gap 2 — "Queued · Up next" must be derivable in single
 * and two modes as well as many, whenever the Active window's queued group
 * genuinely makes the next job knowable (`upNext.ts`'s `upNextJobId`, mirrored
 * from `Engine::queue_window`'s Active ordering, verified against
 * `Engine::start_next`/`start_ready`'s own selection scan).
 */
describe("activity band — 'Queued · Up next' from authoritative Active ordering", () => {
  it("derives up-next through the shared, tested helper, not a per-mode inline guess", () => {
    expect(component).toContain("upNextJobId(");
  });

  it("applies up-next in single mode", () => {
    const singleRowBody = component.slice(
      component.indexOf("function SingleRow"),
      component.indexOf("function CompactRow"),
    );
    expect(singleRowBody).toMatch(/upNext/);
  });

  it("applies up-next per addressed job in two mode", () => {
    const twoRowsBody = component.slice(
      component.indexOf("function TwoRows"),
      component.indexOf("function ManyRow"),
    );
    expect(twoRowsBody).toContain("upNext");
  });

  it("keeps applying up-next in many mode", () => {
    const manyRowBody = component.slice(
      component.indexOf("function ManyRow"),
      component.indexOf("export function ActivityRow"),
    );
    expect(manyRowBody).toContain("upNext");
  });
});

/**
 * Task 4.3 fix round 2 — the helper already returns three slots, but both
 * surfaces throw empty/Details away. These tests look at the DOM wiring and
 * CSS, not the token `actionSlots(`.
 */
function bandRowSlotsBody(): string {
  return component.slice(component.indexOf("function RowSlots"), component.indexOf("function IdleRow"));
}

function bandRowActionBody(): string {
  return component.slice(component.indexOf("function RowActionButton"), component.indexOf("function DetailsButton"));
}

describe("activity band — three slots on screen, including empty", () => {
  it("RowSlots mounts slot 0, 1 and 2 in that order so Details sits in the action cluster", () => {
    const rowSlots = bandRowSlotsBody();
    expect(rowSlots).toContain("slots()[0]");
    expect(rowSlots).toContain("slots()[1]");
    expect(rowSlots).toContain("slots()[2]");
    expect(rowSlots.indexOf("slots()[0]")).toBeLessThan(rowSlots.indexOf("slots()[1]"));
    expect(rowSlots.indexOf("slots()[1]")).toBeLessThan(rowSlots.indexOf("slots()[2]"));
    expect(rowSlots).toContain("onOpenDetails");
    expect(bandRowActionBody()).toContain('data-action="details"');
    expect(bandRowActionBody()).toMatch(/>Details</);
  });

  it("renders an empty middle cell instead of omitting the slot", () => {
    const rowAction = bandRowActionBody();
    expect(rowAction).toContain('kind === "empty"');
    expect(rowAction).toContain("activity-row__slot-empty");
    expect(rowAction).toContain('aria-hidden="true"');
  });

  it("does not wrap every slot in Show-when-action, which drops empty and Details", () => {
    const rowAction = bandRowActionBody();
    expect(rowAction).not.toMatch(/<Show when=\{action\(\)\}>/);
  });

  it("lays the three slots on a three-column grid that keeps an empty column occupying space", () => {
    expect(styles).toMatch(
      /\.activity-row__controls\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:\s*repeat\(3,/s,
    );
    expect(styles).toMatch(/\.activity-row__slot-empty\s*\{/);
    expect(styles).not.toMatch(/\.activity-row__slot-empty[^{]*\{[^}]*display:\s*none/);
    expect(styles).not.toMatch(/\.activity-row__controls\s*\{[^}]*display:\s*none/);
  });
});

describe("activity band — identity-safe activation is a real gesture", () => {
  it("calls setPointerCapture on pointer-down so a regroup cannot retarget the same pointer onto a different row", () => {
    const rowAction = bandRowActionBody();
    expect(rowAction).toContain("setPointerCapture");
  });

  it("stores the live job occupying the slot at pointer-down and Enter/Space keydown", () => {
    const rowAction = bandRowActionBody();
    expect(rowAction).toMatch(/onPointerDown[\s\S]*captured\s*=\s*props\.getCurrentJobId\(\)/);
    expect(rowAction).toMatch(/onKeyDown[\s\S]*(Enter|Space)[\s\S]*captured\s*=\s*props\.getCurrentJobId\(\)/);
  });

  it("dispatches the captured id into onJobAction, never the render-time props.jobId", () => {
    const rowAction = bandRowActionBody();
    expect(rowAction).toMatch(/onJobAction\(\s*captured/);
    expect(rowAction).not.toMatch(/onJobAction\(\s*props\.jobId/);
  });

  it("keys two-mode rows by index so the same row element can hold a different job after regroup", () => {
    const twoRows = component.slice(component.indexOf("function TwoRows"), component.indexOf("function ManyRow"));
    expect(twoRows).toContain("<Index");
    expect(twoRows).not.toMatch(/<For each=\{props\.jobIds\}/);
  });
});

/**
 * Task 4.1 fix round 2 — two-mode bytes, blocked speed/ETA (bandText.test.ts),
 * and a 1024×768 wrap that hides speed/ETA before Details.
 */
describe("activity band — two-mode rows show byte counts", () => {
  it("CompactRow renders presentation.bytesText the same way SingleRow does", () => {
    const compactRowBody = component.slice(
      component.indexOf("function CompactRow"),
      component.indexOf("function TwoRows"),
    );
    expect(compactRowBody).toContain("activity-row__bytes");
    expect(compactRowBody).toContain("bytesText");
  });
});

describe("activity band — narrow two-operation view remains actionable", () => {
  /**
   * Task 8.4 replaces the per-row wrap with one shared row grid: wrapping the
   * track onto its own line is exactly what put the two rows' bars at
   * different x positions. The narrow rule now frees the hidden metadata
   * columns and lets the single flexible track column take the width back —
   * `operations-band-layout.spec.ts` measures that at 1024×768.
   */
  it("gives the track the freed width through the shared row grid, not a per-row wrap", () => {
    expect(styles).toMatch(/\.activity-row__compact-row\s*\{[^}]*display:\s*contents;/s);
    expect(styles).not.toMatch(/\.activity-row__compact-row\s*\{[^}]*flex-wrap:\s*wrap;/s);
    expect(styles).toMatch(
      /\.activity-row__two,\s*\.activity-row__many\s*\{[^}]*display:\s*grid;[^}]*grid-template-columns:/s,
    );
  });

  it("at 64rem hides two-mode speed/ETA and bytes before truncating the title or dropping Details", () => {
    const marker = "@media (max-width: 64rem)";
    const start = styles.indexOf(marker);
    expect(start).toBeGreaterThan(-1);
    const block = styles.slice(start, start + 1200);
    expect(block).toMatch(/\.activity-row--two[\s\S]*\.activity-row__speed-eta[\s\S]*display:\s*none/);
    expect(block).toMatch(/\.activity-row--two[\s\S]*\.activity-row__bytes[\s\S]*display:\s*none/);
    expect(block).not.toMatch(/\.activity-row__controls\s*\{[^}]*display:\s*none/);
    expect(block).not.toMatch(/\.activity-row__control\s*\{[^}]*display:\s*none/);
    expect(block).not.toMatch(/\[data-action="details"\][^{]*\{[^}]*display:\s*none/);
  });
});

describe("activity band — Details addresses the job", () => {
  it("main.tsx passes the job id through onOpenDetails instead of dropping it", () => {
    expect(shell).toMatch(/onOpenDetails=\{\(jobId\)\s*=>/);
    expect(shell).toMatch(/queue\.openDetails\(jobId\)/);
    expect(shell).not.toMatch(/onOpenDetails=\{\(\)\s*=>/);
  });
});

describe("activity band — progress is a named widget", () => {
  it("the track is a progressbar with min/max, valuetext, and an operation name — not aria-hidden", () => {
    const trackFn = component.slice(component.indexOf("function Track("), component.indexOf("function TrackPercent"));
    expect(trackFn).toContain('role="progressbar"');
    expect(trackFn).toContain("aria-valuemin={0}");
    expect(trackFn).toContain("aria-valuemax={100}");
    expect(trackFn).toContain("aria-valuenow");
    expect(trackFn).toContain("aria-valuetext");
    expect(trackFn).toContain("aria-label");
    expect(trackFn).not.toContain('aria-hidden="true"');
    expect(trackFn).toContain("Not started");
    expect(trackFn).toContain("Indeterminate");
  });

  it("labels the single-mode track Overall", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    expect(singleRow).toContain("OVERALL_TRACK_LABEL");
    expect(singleRow).toMatch(/<Track[\s\S]*label=\{OVERALL_TRACK_LABEL\}/);
  });
});

/**
 * Task 8.1 — one prose title (`operationTitle.ts`), shared by the band, the
 * drawer and the details dialog, replacing the wire shorthand
 * `` `${verb} job ${id}` `` this band used to build inline.
 */
describe("activity band — one shared prose title, not an inline wire shorthand", () => {
  it("derives every row's title through the shared operationTitle helper, not an inline wire shorthand", () => {
    expect(component).toContain("operationTitle(");
    const detailsButtonFn = component.slice(component.indexOf("function DetailsButton"), component.indexOf("function Track"));
    expect(detailsButtonFn).not.toMatch(/\.verb\(\)/);
  });

  it("feeds SingleRow's title the fetched Observation, not undefined", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    expect(singleRow).toMatch(/operationTitle\([\s\S]*?props\.observation\(/);
  });

  it("feeds ManyRow's featured row an Observation accessor, closing the many-mode title gap", () => {
    const manyRow = component.slice(component.indexOf("function ManyRow"), component.indexOf("export function ActivityRow"));
    expect(manyRow).toContain("observation");
    expect(manyRow).toMatch(/<CompactRow[\s\S]*observation=\{props\.observation\}/);
  });

  it("keeps the Details button's aria-label unambiguous now the visible label is prose, not id-bearing text", () => {
    const detailsButtonFn = component.slice(component.indexOf("function DetailsButton"), component.indexOf("function Track"));
    expect(detailsButtonFn).toMatch(/aria-label=\{`[^`]*\$\{props\.jobId\}[^`]*`\}/);
  });
});

/**
 * Task 8.2 — rebuild the closed band to `operations-single.png` /
 * `operations-two.png`: percent outside the fill, an operation icon, title
 * stacked over a state badge, bordered Details/Pause/Cancel slots, a
 * labelled Undo, and the dropped "Overall" word (kept as the track's
 * accessible name only).
 */
function trackFnBody(): string {
  return component.slice(component.indexOf("function Track("), component.indexOf("function TrackPercent"));
}

describe("closed band — percent lives outside the fill (task 8.2)", () => {
  it("never nests activity-row__percent inside the filled bar span — the clipped-digits defect", () => {
    expect(component).not.toMatch(/<span class="activity-row__bar"[^>]*>[\s\S]{0,80}activity-row__percent/);
  });

  it("derives the visible percent through the shared, tested percentText helper, not a local recompute", () => {
    expect(component).toContain("percentText(");
  });

  it("Track itself no longer renders any activity-row__percent — callers place it outside the track", () => {
    expect(trackFnBody()).not.toContain("activity-row__percent");
  });
});

describe("closed band — operation icon, title over a state badge (task 8.2)", () => {
  it("renders a per-row operation glyph through the shared operationIcon helper", () => {
    expect(component).toContain("operationIcon(");
  });

  it("groups the title with its state in both single and compact rows", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    const compactRow = component.slice(component.indexOf("function CompactRow"), component.indexOf("function TwoRows"));
    expect(singleRow).toContain("activity-row__title-state");
    expect(compactRow).toContain("activity-row__title-state");
  });
});

/**
 * Task 8.4, from a live run of the 8.2 band: the state pill and the stacked
 * title/state pair were applied to every mode, but the mockups only draw them
 * that way in one each. `operations-single.png` puts plain secondary state
 * text under a heading-weight title; `operations-two.png` puts a tinted badge
 * beside the title on one line, because there the badge is what separates two
 * rows' titles. Geometry and colour are measured in
 * `e2e/operations-band-layout.spec.ts`; these pin the DOM/CSS wiring.
 */
describe("closed band — state badge belongs to the compact rows only (task 8.4)", () => {
  it("gives single mode plain state text, not a tinted pill", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    expect(singleRow).toContain("activity-row__state");
    expect(singleRow).not.toContain("activity-row__state--badge");
  });

  it("keeps the badge on the compact rows and puts it beside the title", () => {
    const compactRow = component.slice(component.indexOf("function CompactRow"), component.indexOf("function TwoRows"));
    expect(compactRow).toContain("activity-row__state--badge");
    expect(compactRow).toContain("activity-row__title-state--inline");
    expect(styles).toMatch(/\.activity-row__title-state--inline\s*\{[^}]*flex-direction:\s*row;/s);
  });

  it("cuts a long failure reason off instead of drawing it over the track", () => {
    expect(styles).toMatch(/\.activity-row__state\s*\{[^}]*overflow:\s*hidden;[^}]*text-overflow:\s*ellipsis;/s);
    expect(styles).toMatch(/\.activity-row__state--badge\s*\{[^}]*flex:\s*0 1 auto;[^}]*max-width:/s);
    // The whole reason stays one hover away.
    expect(component.match(/title=\{presentation\(\)\?\.headline\}/g)).toHaveLength(2);
  });

  it("sizes single mode's title and state as distinct type steps", () => {
    expect(styles).toMatch(/\.activity-row--single \.activity-row__title\s*\{[^}]*font-size:\s*var\(--text-base\)/s);
    expect(styles).toMatch(/\.activity-row--single \.activity-row__state\s*\{[^}]*font-size:\s*var\(--text-xs\)/s);
  });
});

describe("closed band — Queue and Undo ride the first line (task 8.4)", () => {
  it("renders one trailing cluster component, mounted by each mode's own first line", () => {
    expect(component).toContain("function BandTrailing");
    const modes = ["function IdleRow", "function SingleRow", "function TwoRows", "function ManyRow"];
    for (const marker of modes) {
      const start = component.indexOf(marker);
      expect(start, `${marker} exists`).toBeGreaterThan(-1);
      const body = component.slice(start, start + 2600);
      expect(body, `${marker} mounts the trailing cluster`).toContain("<BandTrailing");
    }
  });

  it("no longer leaves Queue/Undo as full-height siblings of the whole band", () => {
    const bandBody = component.slice(component.indexOf("export function ActivityRow"));
    // Markup, not any mention: task 8.5's focus handoff between the two
    // halves of the Queue disclosure names the toggle as a CSS selector here,
    // which is not the same thing as rendering it as a sibling of the band.
    expect(bandBody).not.toContain('class="activity-row__queue-toggle"');
    expect(bandBody).not.toContain('class="activity-row__undo-control"');
    expect(styles).not.toMatch(/\.activity-row__undo-control\s*\{[^}]*align-self:\s*stretch;/s);
    expect(styles).toMatch(/\.activity-row__undo-button\s*\{[^}]*display:\s*inline-flex;/s);
    expect(styles).toMatch(/\.activity-row__undo-button\s*\{[^}]*min-height:\s*var\(--control-height\)/s);
  });
});

describe("closed band — fixed slot columns and one operation mark (task 8.4)", () => {
  it("sizes all three slots from one width token, so an empty slot holds its column", () => {
    expect(styles).toMatch(/\.activity-row\s*\{[^}]*--band-slot:/s);
    expect(styles).toMatch(/\.activity-row__controls\s*\{[^}]*grid-template-columns:\s*repeat\(3,\s*var\(--band-slot\)\)/s);
    expect(styles).toMatch(/\.activity-row__slot-empty\s*\{[^}]*min-width:\s*var\(--band-slot\)/s);
  });

  it("places every compact-row cell in a named column of the shared grid", () => {
    for (const cell of ["icon", "title-state", "track", "percent", "bytes", "speed-eta", "controls"]) {
      expect(
        styles,
        `${cell} names its column`,
      ).toMatch(new RegExp(`\\.activity-row__compact-row > \\.activity-row__${cell}\\s*\\{[^}]*grid-column:`, "s"));
    }
  });

  it("draws the operation glyph in the accent role, control-sized in single mode", () => {
    expect(styles).toMatch(/\.activity-row__icon\s*\{[^}]*color:\s*var\(--action\)/s);
    expect(styles).toMatch(
      /\.activity-row--single \.activity-row__icon\s*\{[^}]*height:\s*calc\(var\(--control-height\)/s,
    );
  });
});

describe("closed band — bordered action slots on consistent baselines (task 8.2)", () => {
  it("gives every addressed control (Details/Pause/Resume/Review/Cancel) a full border, not just a left divider", () => {
    expect(styles).toMatch(/\.activity-row__control\s*\{[^}]*border:\s*1px solid var\(--border-subtle\);[^}]*border-radius:/s);
  });

  it("keeps the title button borderless — it is the row's own label, not an addressed slot", () => {
    expect(styles).toMatch(/\.activity-row__title\s*\{[^}]*border:\s*0;/s);
  });

  it("borders the Queue disclosure the same way as the addressed slots", () => {
    expect(styles).toMatch(/\.activity-row__queue-toggle\s*\{[^}]*border:\s*1px solid var\(--border-subtle\);[^}]*border-radius:/s);
  });
});

describe("closed band — Undo is a labelled control (task 8.2)", () => {
  it("shows the word Undo beside its icon, not an icon-only control", () => {
    const undoControlMarkup = component.slice(
      component.indexOf('class="activity-row__undo-control"'),
      component.indexOf('id="global-undo-explanation"'),
    );
    expect(undoControlMarkup).toMatch(/>Undo</);
  });
});

describe("closed band — Overall stays an accessible name, never printed text (task 8.2)", () => {
  it("no longer prints a standalone Overall label span in the single-mode detail line", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    expect(singleRow).not.toContain("activity-row__track-label");
  });

  it("still carries Overall as the single-mode track's own accessible name", () => {
    const singleRow = component.slice(component.indexOf("function SingleRow"), component.indexOf("function CompactRow"));
    expect(singleRow).toMatch(/<Track[\s\S]*label=\{OVERALL_TRACK_LABEL\}/);
  });
});

describe("closed band — two-mode header names the surface, per the mockup (task 8.2)", () => {
  it("says 'Operations' beside the running/queued counts summary", () => {
    const twoRows = component.slice(component.indexOf("function TwoRows"), component.indexOf("function ManyRow"));
    expect(twoRows).toContain("Operations");
    expect(twoRows).toContain("stateCountsSummary(");
  });
});
