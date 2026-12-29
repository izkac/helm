/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.5 — the fed pane's strip says, in words,
 * what does not work on find results and how to get it back, so a disabled
 * sort header or checkbox is never the only clue (FIND.md F09 "truthful
 * operation restrictions").
 */
import { render } from "solid-js/web";
import { afterEach, describe, expect, it } from "vitest";

import { FED_PANE_NOTE } from "./fedPaneRestrictions";
import { FindResultsStrip, findResultsHeading } from "./FindResultsStrip";

const disposers: Array<() => void> = [];
afterEach(() => {
  while (disposers.length > 0) disposers.pop()!();
  document.body.innerHTML = "";
});

describe("fed pane strip restriction note", () => {
  it("states that filter and Refresh are off, and that Close results restores them", () => {
    const host = document.createElement("div");
    document.body.append(host);
    disposers.push(
      render(
        () =>
          FindResultsStrip({
            side: "left",
            location: "/search",
            closing: false,
            onClose: () => undefined,
            onEditSearch: () => undefined,
            children: "Find results",
          }),
        host,
      ),
    );
    const note = document.querySelector<HTMLElement>('[data-testid="pane-left-find-restrictions"]');
    expect(note).not.toBeNull();
    expect(note!.textContent).toBe(FED_PANE_NOTE);
    expect(FED_PANE_NOTE).toMatch(/filter/i);
    expect(FED_PANE_NOTE).toMatch(/Refresh/);
    // UX-10: sort and selection work on find results; the note must not
    // say otherwise.
    expect(FED_PANE_NOTE).not.toMatch(/sort/i);
    expect(FED_PANE_NOTE).not.toMatch(/select/i);
    expect(FED_PANE_NOTE).toMatch(/Close results/);
    // The note belongs to the strip the Close control is in.
    const strip = document.querySelector('[data-testid="pane-left-find-strip"]')!;
    expect(strip.contains(note)).toBe(true);
  });

  it("names the query and the searched root in the heading that replaces the breadcrumbs", () => {
    expect(findResultsHeading({ pattern: "*.log", root: "/var/log" })).toBe("Find results: *.log in /var/log");
  });
});
