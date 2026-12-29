/**
 * Catalogue keyboard and screen-reader contract (task 5.4).
 *
 * State must survive with the colours turned off, focus must be addressed by
 * the endpoint's stable id rather than its position, and the one modal step
 * must trap focus and give it back to the row that raised it.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import type { CatalogueRow, DiscoveryStatusSnapshot } from "../generated/api";
import {
  catalogueRowAriaLabel,
  catalogueRowState,
  discoveryPresentation,
  resolveCatalogueCursor,
} from "./cataloguePanel";

const panel = readFileSync(new URL("./CataloguePanel.tsx", import.meta.url), "utf8");
const chooser = readFileSync(new URL("../overlays/MountChoiceOverlay.tsx", import.meta.url), "utf8");

function row(overrides: Partial<CatalogueRow> = {}): CatalogueRow {
  return {
    id: "ep:smb:atheneum.local/multimedia",
    label: "Multimedia",
    host: "atheneum.local",
    share: "multimedia",
    address: "smb://atheneum.local/multimedia",
    protocol: "smb",
    observation: "not_observed",
    observed_at_ms: null,
    saved_nicknames: [],
    mounts: [],
    capabilities: { browsable_server: true, connect_supported: false, disconnect_supported: false, reason: null },
    ...overrides,
  };
}

function snapshot(status: DiscoveryStatusSnapshot["status"]): DiscoveryStatusSnapshot {
  return { status, observations: [], round: 1, truncated: false, completion: null };
}

describe("state is readable without colour", () => {
  it("gives every distinct state its own words beside the shared dot", () => {
    const states = [
      catalogueRowState(row({ mounts: [{ label: "m", location_id: "l", root: "/r", disconnect_supported: true, disconnect_reason: null }] })),
      catalogueRowState(row({ observation: "found_nearby" })),
      catalogueRowState(row({ observation: "previously_seen" })),
      catalogueRowState(row()),
    ];

    expect(new Set(states.map((state) => state.text)).size).toBe(4);
    for (const state of states) {
      expect(state.text.trim().length).toBeGreaterThan(0);
    }
    // Tone is support only: two states may share a tone, never a blank text.
    expect(states.every((state) => state.tone.length > 0)).toBe(true);
  });

  it("puts the state text into the row's accessible name, not only its cell", () => {
    expect(catalogueRowAriaLabel(row({ observation: "previously_seen" }))).toContain("Previously seen");
    expect(catalogueRowAriaLabel(row({ observation: "found_nearby" }))).toContain("Found nearby");
  });

  it("announces each discovery stage in words", () => {
    expect(discoveryPresentation(snapshot({ state: "looking", since_ms: 1 })).text).toBe("Looking for servers…");
    expect(discoveryPresentation(snapshot({ state: "complete", at_ms: 2, empty: true })).text).toBe("No servers found nearby");
    expect(discoveryPresentation(snapshot({ state: "partial", at_ms: 3, errors: [] })).text.length).toBeGreaterThan(0);
    expect(discoveryPresentation(snapshot({ state: "unavailable", at_ms: 4, reason: "no helper" })).detail).toBe("no helper");
  });

  it("renders those stages as polite status regions, not alerts", () => {
    expect(panel).toContain('<p class="catalogue__status" role="status">{discoveryState().text}</p>');
    expect(panel).toContain('<div class="catalogue__notice catalogue__notice--attention" role="status">');
    expect(panel).toContain('<p class="catalogue__notice catalogue__notice--attention" role="status">');
    // A discovery stage is never an alert; only a refused action is.
    const stages = panel.slice(
      panel.indexOf('<Show when={discoveryState().kind === "looking"}>'),
      panel.indexOf('<Show when={groups()?.truncated}>'),
    );
    expect(stages.length).toBeGreaterThan(0);
    expect(stages).not.toContain('role="alert"');
  });
});

describe("focus follows the endpoint, not the row number", () => {
  it("stays on the same endpoint when a refresh changes state and order", () => {
    const before = [row({ id: "a" }), row({ id: "b" }), row({ id: "c" })];
    const afterRefresh = [row({ id: "c" }), row({ id: "b", mounts: [] }), row({ id: "a" })];
    const index = before.findIndex((item) => item.id === "b");

    expect(resolveCatalogueCursor(afterRefresh, "b", index)).toBe("b");
  });

  it("re-queries the row element by id rather than reusing a stale node", () => {
    expect(panel).toContain("function focusRowById");
    // Scanned by id, not built into a selector — the id is core's canonical
    // endpoint string, not a CSS token.
    expect(panel).toContain('root?.querySelectorAll<HTMLElement>("[data-row-id]")');
    expect(panel).toContain("candidate.dataset.rowId === id");
    expect(panel).toContain("function restoreLostRowFocus");
    expect(panel).toContain("queueMicrotask(() => {");
  });

  it("returns focus to the invoking row when a row menu closes", () => {
    const closeMenu = panel.slice(panel.indexOf("function closeMenu"), panel.indexOf("function openMenu"));
    expect(closeMenu).toContain("returnFocusId");
    expect(closeMenu).toContain("focusRowById(id)");
    const openMenu = panel.slice(panel.indexOf("function openMenu"));
    expect(openMenu.slice(0, 300)).toContain("returnFocusId = id");
  });

  it("keeps only the cursor row in the tab order so Tab leaves the table", () => {
    expect(panel).toContain("tabIndex={cursor() === row.id ? 0 : -1}");
    expect(panel).toContain("tabIndex={cursor() === share.address ? 0 : -1}");
  });
});

describe("the one modal step", () => {
  it("traps Tab at both ends and closes on Escape", () => {
    expect(chooser).toContain('event.key === "Tab"');
    expect(chooser).toContain("event.shiftKey && document.activeElement === first");
    expect(chooser).toContain("document.activeElement === last");
    expect(chooser).toContain('event.key === "Escape"');
    expect(chooser).toContain("showModal()");
  });

  it("gives focus back to its invoker on every exit path", () => {
    // `onClose` fires for Escape, Cancel and a completed action alike.
    expect(chooser).toContain("onClose={() => { props.returnFocus(); props.onClose(); }}");
  });
});
