/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 3.5 — the six everyday criteria on the
 * Search page, rendered: File name, Containing text, Search scope, Maximum
 * depth (directly after scope, before Search in), Search in and File type,
 * in that order beside the results. Depth 0 searches root entries only and
 * never moves the Advanced count; an invalid depth is reported on Search —
 * even when Search is pressed from another page — without dispatching or
 * replacing the results already on screen.
 */
import { afterEach, describe, expect, it } from "vitest";

import {
  byTestId,
  clickTestId,
  mountFind,
  pageOf,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

afterEach(() => unmountAll());

const GROUPS = [
  { id: "images", label: "Images", extensions: ["png", "jpg"] },
  { id: "code", label: "Source code", extensions: ["rs", "ts"] },
];

const EVERYDAY = [
  ["find-name-input", "File name"],
  ["find-content-input", "Containing text"],
  ["find-scope", "Search scope"],
  ["find-max-depth", "Maximum depth"],
  ["find-root-input", "Search in"],
  ["find-search-method", "Search method"],
  ["find-file-type", "File type"],
] as const;

function starts(backend: { commands: unknown[] }): Record<string, unknown>[] {
  return backend.commands.flatMap((command) => {
    const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute;
    return call?.id === "find.start" ? [call.args ?? {}] : [];
  });
}

function advancedTab(): HTMLElement {
  return byTestId("find-advanced-toggle");
}

async function change(id: string, value: string): Promise<void> {
  const select = byTestId<HTMLSelectElement>(id);
  select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

describe("everyday criteria", () => {
  it("are the seven Search fields, in order, with depth directly after scope", async () => {
    mountFind({ hits: [], groups: GROUPS, activePanePath: "/search" });
    await settle();
    const criteria = byTestId("find-form");
    const fields = [...criteria.querySelectorAll<HTMLElement>(".find-overlay__field")];
    expect(fields).toHaveLength(EVERYDAY.length);
    fields.forEach((field, index) => {
      const [id, label] = EVERYDAY[index]!;
      expect(field.querySelector(`[data-testid="${id}"]`), `field ${index + 1} holds ${id}`).not.toBeNull();
      expect(field.querySelector("label")?.textContent?.trim()).toBe(label);
      const control = byTestId(id);
      expect(document.querySelector(`label[for="${control.id}"]`)?.textContent?.trim()).toBe(label);
    });
    const results = byTestId("find-results");
    for (const [id] of EVERYDAY) expect(pageOf(byTestId(id))?.id).toBe("find-page-search");
    expect(results.closest('[role="tabpanel"]')).toBeNull();
    expect(results.closest(".find-overlay__pages")).toBe(pageOf(byTestId("find-scope"))?.parentElement);
  });

  it("offers core's file types and the four search scopes", async () => {
    mountFind({ hits: [], groups: GROUPS, activePanePath: "/search" });
    await settle();
    // Several types can be ticked (task 7.7): the field is a toggle that
    // opens core's checklist, and says "Any type" while nothing is ticked.
    const toggle = byTestId("find-file-type");
    expect(toggle.textContent?.trim()).toBe("Any type");
    toggle.click();
    await settle();
    const types = [
      ...byTestId("find-file-type-options").querySelectorAll<HTMLInputElement>('input[type="checkbox"]'),
    ].map((box) => [box.value, box.closest("label")?.textContent?.trim()]);
    expect(types).toEqual([
      ["images", "Images"],
      ["code", "Source code"],
    ]);
    const scopes = [...byTestId<HTMLSelectElement>("find-scope").options].map((o) => o.value);
    expect(scopes).toEqual(["current_pane", "both_panes", "selected_folders", "custom"]);
    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe("current_pane");
  });
});

describe("maximum depth", () => {
  it("sends 0 as root entries only and leaves the Advanced count alone", async () => {
    const { backend } = mountFind({ hits: [], groups: GROUPS, activePanePath: "/search" });
    await settle();
    expect(advancedTab().textContent?.trim()).toBe("Advanced");
    await typeInto("find-name-input", "x");
    await typeInto("find-max-depth", "0");
    expect(advancedTab().textContent?.trim(), "depth is not an Advanced option").toBe("Advanced");
    await clickTestId("find-start");
    expect(starts(backend)).toEqual([{ name: "x", root: "/search", max_depth: 0 }]);
  });

  it("counts real Advanced options in the tab label", async () => {
    mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    advancedTab().click();
    await settle();
    byTestId<HTMLInputElement>("find-match-case").click();
    await settle();
    expect(advancedTab().textContent?.replace(/\s+/g, " ").trim()).toBe("Advanced · 1");
  });

  it("reports an invalid depth on Search, from any page, keeping the results", async () => {
    const { backend } = mountFind({
      hits: [{ path: "/search/a.txt" }, { path: "/search/b.txt" }],
      activePanePath: "/search",
    });
    await settle();
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
    expect(starts(backend)).toHaveLength(1);
    const before = byTestId("find-results").querySelectorAll('[role="option"]').length;
    expect(before).toBe(2);

    await typeInto("find-max-depth", "-2");
    advancedTab().click();
    await settle();
    await clickTestId("find-start");

    expect(starts(backend), "an invalid draft never dispatches").toHaveLength(1);
    const depth = byTestId<HTMLInputElement>("find-max-depth");
    expect(shown(depth), "the Search page is brought back").toBe(true);
    expect(document.activeElement).toBe(depth);
    expect(depth.getAttribute("aria-invalid")).toBe("true");
    const error = byTestId("find-max-depth-error");
    expect(error.textContent).toBe("Invalid max depth: -2");
    expect(depth.closest(".find-overlay__field")?.contains(error)).toBe(true);
    expect(depth.getAttribute("aria-describedby")).toBe(error.id);
    expect(byTestId("find-results").querySelectorAll('[role="option"]')).toHaveLength(before);
  });
});

describe("search scope", () => {
  it("sends a pane scope, and typing a location switches to Custom", async () => {
    const { backend } = mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "x");
    await change("find-scope", "both_panes");
    await clickTestId("find-start");
    expect(starts(backend).at(-1)).toEqual({ name: "x", scope: "both_panes" });

    await typeInto("find-root-input", "/elsewhere");
    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe("custom");
    await clickTestId("find-start");
    expect(starts(backend).at(-1)).toEqual({ name: "x", root: "/elsewhere" });

    await clickTestId("find-root-current");
    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe("current_pane");
    expect(byTestId<HTMLInputElement>("find-root-input").value).toBe("/search");
  });

  it("sends the chosen file type", async () => {
    const { backend } = mountFind({ hits: [], groups: GROUPS, activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "x");
    byTestId("find-file-type").click();
    await settle();
    byTestId<HTMLInputElement>("find-file-type-option-code").click();
    await settle();
    await clickTestId("find-start");
    expect(starts(backend).at(-1)).toEqual({
      name: "x",
      root: "/search",
      extension_groups: ["code"],
    });
  });
});
