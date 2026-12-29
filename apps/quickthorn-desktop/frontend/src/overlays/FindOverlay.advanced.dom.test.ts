/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 3.2 — the full-width Advanced page, the
 * shared footer, owning-page validation and submitted-versus-draft labels,
 * rendered for real (jsdom) over the real controller and a fake core.
 *
 * - Advanced hosts the criteria core accepts today: name mode / target /
 *   case, content mode / case / whole words, entry kind, hidden entries,
 *   size bounds, modified age or calendar range, and basename exclusions
 *   with the opt-in common-project preset.
 * - Its tab label counts active options and the Search page summarizes them.
 * - A refused field — by the dialog or by core — brings its page forward,
 *   is focused, and carries a linked error; the results stay.
 * - The footer holds the status once and the primary action on every page.
 * - Results are labelled from the submitted query; an edited draft is marked
 *   as changed, and a remote root reads as its location.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CoreError } from "../coreError";

import {
  byTestId,
  clickTestId,
  maybeTestId,
  mountFind,
  pageOf,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

const writeText = vi.fn(async (_text: string) => undefined);

beforeEach(() => {
  writeText.mockClear();
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
});
afterEach(() => unmountAll());

const HITS = [{ path: "/search/a.txt" }, { path: "/search/sub/b.txt" }];

function advancedTab(): HTMLElement {
  return byTestId("find-advanced-toggle");
}

function advancedPage(): HTMLElement {
  return document.getElementById("find-page-advanced")!;
}

function rowCount(): number {
  return byTestId("find-results").querySelectorAll('[role="option"]').length;
}

async function change(id: string, value: string): Promise<void> {
  const control = byTestId<HTMLSelectElement | HTMLInputElement>(id);
  control.value = value;
  control.dispatchEvent(new Event("change", { bubbles: true }));
  control.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}

async function openAdvanced(): Promise<void> {
  advancedTab().click();
  await settle();
}

async function searched(options: Parameters<typeof mountFind>[0] = { hits: HITS }) {
  const mounted = mountFind({ activePanePath: "/search", ...options });
  await settle();
  await typeInto("find-name-input", "txt");
  await clickTestId("find-start");
  return mounted;
}

/** The linked error of a control: its `aria-describedby` element. */
function describedError(control: HTMLElement): HTMLElement {
  const id = control.getAttribute("aria-describedby");
  expect(id, "the invalid control names its error").toBeTruthy();
  const error = document.getElementById(id!);
  expect(error, `#${id} exists`).not.toBeNull();
  return error!;
}

describe("the Advanced page", () => {
  it("hosts every criterion core accepts today, full width", async () => {
    mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    for (const id of [
      "find-name-mode-text",
      "find-name-mode-wildcard",
      "find-name-mode-exact",
      "find-regex",
      "find-name-target",
      "find-match-case",
      "find-content-mode",
      "find-content-match-case",
      "find-whole-words",
      "find-target-files",
      "find-target-dirs",
      "find-target-all",
      "find-hidden",
      "find-size-min",
      "find-size-max",
      "find-modified",
      "find-exclude-files",
      "find-exclude-folders",
      "find-exclude-preset",
    ]) {
      expect(pageOf(byTestId(id)), `${id} is on Advanced`).toBe(advancedPage());
    }
    expect(byTestId<HTMLInputElement>("find-name-mode-text").checked, "Text is the default").toBe(true);
    expect(byTestId<HTMLSelectElement>("find-hidden").value).toBe("include");
    expect(byTestId<HTMLSelectElement>("find-content-mode").value).toBe("contains");
  });

  it("reveals age or calendar inputs for the modified choice", async () => {
    mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    await openAdvanced();
    expect(maybeTestId("find-modified-amount")).toBeNull();
    await change("find-modified", "older_than");
    expect(shown(byTestId("find-modified-amount"))).toBe(true);
    expect(byTestId<HTMLSelectElement>("find-modified-unit").value).toBe("days");
    await change("find-modified", "range");
    expect(maybeTestId("find-modified-amount")).toBeNull();
    expect(byTestId<HTMLInputElement>("find-modified-from").type).toBe("date");
    expect(byTestId<HTMLInputElement>("find-modified-to").type).toBe("date");
  });

  it("counts active options on its tab, summarizes them on Search and sends them", async () => {
    const { backend } = mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "x");
    await openAdvanced();
    byTestId<HTMLInputElement>("find-name-mode-exact").click();
    await settle();
    await change("find-hidden", "exclude");
    await clickTestId("find-exclude-preset");
    expect(byTestId<HTMLInputElement>("find-exclude-folders").value).toBe(".git; node_modules; target");
    expect(advancedTab().textContent?.replace(/\s+/g, " ").trim()).toBe("Advanced · 3");

    byTestId("find-tab-search").click();
    await settle();
    const summary = byTestId("find-advanced-summary");
    expect(shown(summary)).toBe(true);
    expect(pageOf(summary)).toBe(pageOf(byTestId("find-scope")));
    expect(summary.textContent).toContain("Exact name");
    expect(summary.textContent).toContain("No hidden");
    expect(summary.textContent).toContain("Skip folders: .git; node_modules; target");

    await clickTestId("find-start");
    expect(backend.starts()).toEqual([
      {
        name: "x",
        root: "/search",
        name_mode: "exact",
        hidden: "exclude",
        exclude_folders: [".git", "node_modules", "target"],
      },
    ]);

    summary.click();
    await settle();
    expect(shown(advancedPage()), "the summary opens Advanced").toBe(true);
  });

  it("keeps name and content case independent", async () => {
    const { backend } = mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "x");
    await typeInto("find-content-input", "needle");
    await openAdvanced();
    byTestId<HTMLInputElement>("find-match-case").click();
    await settle();
    expect(byTestId<HTMLInputElement>("find-content-match-case").checked).toBe(false);
    await clickTestId("find-start");
    expect(backend.starts().at(-1)).toEqual({
      name: "x",
      root: "/search",
      content: "needle",
      name_match_case: true,
    });
  });
});

describe("validation reveals the owning page", () => {
  it("focuses the reversed size bound from Search, keeping the results and their label", async () => {
    const { backend } = await searched();
    expect(rowCount()).toBe(2);
    const label = byTestId("find-submitted-summary").textContent;

    await openAdvanced();
    await typeInto("find-size-min", "10M");
    await typeInto("find-size-max", "1K");
    byTestId("find-tab-search").click();
    await settle();
    await clickTestId("find-start");

    expect(backend.starts(), "a refused draft never dispatches").toHaveLength(1);
    const max = byTestId<HTMLInputElement>("find-size-max");
    expect(shown(advancedPage()), "Advanced is brought forward").toBe(true);
    expect(document.activeElement).toBe(max);
    expect(max.getAttribute("aria-invalid")).toBe("true");
    expect(byTestId("find-size-min").getAttribute("aria-invalid")).not.toBe("true");
    expect(describedError(max).textContent).toBe("Maximum size is smaller than the minimum");

    byTestId("find-tab-search").click();
    await settle();
    expect(rowCount()).toBe(2);
    expect(byTestId("find-submitted-summary").textContent).toBe(label);
  });

  it("focuses a reversed date range on its end date", async () => {
    const { backend } = await searched();
    await openAdvanced();
    await change("find-modified", "range");
    await change("find-modified-from", "2026-03-10");
    await change("find-modified-to", "2026-03-01");
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);
    const to = byTestId<HTMLInputElement>("find-modified-to");
    expect(document.activeElement).toBe(to);
    expect(describedError(to).textContent).toBe("End date is before the start date");
    expect(rowCount()).toBe(2);
  });

  it("maps core's refusal of an Advanced field onto that field", async () => {
    const { backend } = await searched({
      hits: HITS,
      refuse: (args) =>
        Array.isArray(args.exclude_folders)
          ? new CoreError({
              kind: {
                InvalidFindCriteria: { field: "exclude_folders[1]", problem: { kind: "invalid_value" } },
              },
              reason: "one basename pattern per entry",
            })
          : null,
    });
    await openAdvanced();
    await typeInto("find-exclude-folders", "build; ok");
    byTestId("find-tab-search").click();
    await settle();
    await clickTestId("find-start");

    const folders = byTestId<HTMLInputElement>("find-exclude-folders");
    // The second start reached core, which refused it.
    expect(backend.starts()).toHaveLength(2);
    expect(backend.starts()[1]).toMatchObject({ exclude_folders: ["build", "ok"] });
    expect(shown(folders)).toBe(true);
    expect(document.activeElement).toBe(folders);
    expect(folders.getAttribute("aria-invalid")).toBe("true");
    expect(describedError(folders).textContent).toBe("one basename pattern per entry");
    byTestId("find-tab-search").click();
    await settle();
    expect(rowCount()).toBe(2);
  });

  it("offers Selected folders only with a selection, saying why", async () => {
    mountFind({ hits: [], activePanePath: "/search", activeTab: 4, selectedCount: 0 });
    await settle();
    const option = [...byTestId<HTMLSelectElement>("find-scope").options].find(
      (entry) => entry.value === "selected_folders",
    )!;
    expect(option.disabled).toBe(true);
    expect(option.textContent).toContain("none selected");
    unmountAll();

    mountFind({ hits: [], activePanePath: "/search", activeTab: 4, selectedCount: 2 });
    await settle();
    const enabled = [...byTestId<HTMLSelectElement>("find-scope").options].find(
      (entry) => entry.value === "selected_folders",
    )!;
    expect(enabled.disabled).toBe(false);
  });
});

describe("shared footer", () => {
  it("shows the status once, in the footer", async () => {
    await searched();
    const footer = byTestId("find-footer");
    expect(footer.textContent).toContain("2 hits");
    const dialog = byTestId("find-overlay");
    const occurrences = (dialog.textContent ?? "").split("2 hits").length - 1;
    expect(occurrences, "no second status line").toBe(1);
  });

  it("keeps the right primary action on every page", async () => {
    await searched();
    const primaries = () =>
      [...document.querySelectorAll<HTMLElement>(".shell-overlay__btn--primary")].filter(shown);
    expect(primaries().map((button) => button.dataset.testid)).toEqual(["find-jump"]);
    await openAdvanced();
    expect(primaries().map((button) => button.dataset.testid)).toEqual(["find-start"]);
    byTestId("find-tab-saved").click();
    await settle();
    expect(primaries().map((button) => button.dataset.testid)).toEqual(["find-start"]);
  });

  it("searches from Saved searches and returns to the Search results", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "txt");
    byTestId("find-tab-saved").click();
    await settle();
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);
    expect(shown(byTestId("find-results"))).toBe(true);
    expect(document.getElementById("find-page-search")!.dataset.view).toBe("results");
    expect(rowCount()).toBe(2);
  });

  it("names the running action Stop search", async () => {
    await searched({ hits: HITS, complete: false });
    expect(byTestId("find-start").textContent?.trim()).toBe("Stop search");
  });

  it("keeps a document-order tab sequence: header, tabs, page, footer — no positive tabindex", async () => {
    await searched();
    const dialog = byTestId("find-overlay");
    expect([...dialog.querySelectorAll<HTMLElement>("[tabindex]")].filter((el) => el.tabIndex > 0)).toEqual([]);
    const order = [byTestId("find-close"), byTestId("find-tab-search"), byTestId("find-name-input"), byTestId("find-start")];
    for (let index = 1; index < order.length; index += 1) {
      expect(
        order[index - 1]!.compareDocumentPosition(order[index]!) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    }
    for (const id of ["find-start", "find-cancel"]) expect(byTestId(id).tabIndex).toBe(0);
  });
});

describe("submitted versus draft", () => {
  it("labels results from the submitted query and marks an edited draft", async () => {
    await searched();
    const summary = byTestId("find-submitted-summary");
    expect(summary.textContent).toContain("“txt”");
    expect(maybeTestId("find-draft-changed")).toBeNull();

    await typeInto("find-name-input", "other");
    expect(summary.textContent).toContain("“txt”");
    expect(summary.textContent).not.toContain("other");
    expect(byTestId("find-draft-changed").textContent).toContain("search to apply");

    await typeInto("find-name-input", "txt");
    expect(maybeTestId("find-draft-changed")).toBeNull();
  });

  it("names a remote root by its location, with the actual path to inspect and copy", async () => {
    const actual = "/run/user/1000/gvfs/sftp:host=nas,user=irena/srv/photos";
    await searched({
      hits: [{ path: `${actual}/a.txt` }],
      rootInfo: [
        {
          path: { text: actual, truncated: false },
          remote: {
            protocol: "sftp",
            host: "nas",
            port: 22,
            username: "irena",
            root: "/",
            relative_path: "srv/photos",
          },
        },
      ],
    });
    const location = byTestId("find-submitted-location");
    expect(location.textContent).toBe("SFTP · irena@nas · photos");
    expect(location.getAttribute("title")).toBe(actual);
    await clickTestId("find-copy-location");
    expect(writeText).toHaveBeenCalledWith(actual);
  });
});

describe("a refused Search during a running search", () => {
  it("keeps Searching, the progress bar and Stop search while core walks on", async () => {
    const { backend, controller } = await searched({ hits: HITS, complete: false });
    expect(byTestId("find-start").textContent?.trim()).toBe("Stop search");

    await openAdvanced();
    await typeInto("find-size-min", "10M");
    await typeInto("find-size-max", "1K");
    // Enter in a criteria field submits the draft even while a search runs.
    byTestId<HTMLFormElement>("find-advanced-form").requestSubmit();
    await settle();

    expect(backend.starts(), "the refused draft never dispatches").toHaveLength(1);
    expect(document.activeElement).toBe(byTestId("find-size-max"));
    expect(controller.snapshot().polling, "the running search is still observed").toBe(true);
    expect(byTestId("find-footer").textContent).toMatch(/^Searching…/);
    expect(byTestId("find-start").textContent?.trim()).toBe("Stop search");
    expect(byTestId("find-start").classList.contains("shell-overlay__btn--primary")).toBe(true);
    byTestId("find-tab-search").click();
    await settle();
    expect(shown(byTestId("find-progress"))).toBe(true);

    // The walk's later outcome still reaches the dialog.
    backend.settleAs("stopped");
    await controller.refresh();
    await settle();
    expect(byTestId("find-footer").textContent).toMatch(/^Stopped/);
    expect(byTestId("find-size-max").getAttribute("aria-invalid"), "the refusal stays on its field").toBe("true");
  });
});

describe("result cursor accessibility and scope", () => {
  it("names the cursor row as the listbox's active descendant", async () => {
    await searched();
    const list = byTestId("find-results");
    const active = () => list.getAttribute("aria-activedescendant");
    const selectedId = () => list.querySelector('[role="option"][aria-selected="true"]')?.id;
    expect(selectedId(), "options carry ids").toBeTruthy();
    expect(active()).toBe(selectedId());
    list.focus();
    list.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }));
    await settle();
    expect(list.querySelector('[role="option"][aria-selected="true"]')?.getAttribute("data-testid")).toBe("find-hit-1");
    expect(active()).toBe(selectedId());
    expect(document.getElementById(active()!)?.getAttribute("data-testid")).toBe("find-hit-1");
  });

  it("leaves the hidden results cursor alone for Up/Down in a narrow Criteria field", async () => {
    const { backend } = await searched();
    // jsdom has no layout, so the narrow Criteria / Results bar counts as
    // shown: this is the narrow layout. Back to Criteria, cursor in a field.
    await clickTestId("find-edit-criteria");
    expect(document.getElementById("find-page-search")!.dataset.view).toBe("criteria");
    const name = byTestId<HTMLInputElement>("find-name-input");
    const before = backend.executed().length;
    for (const key of ["ArrowDown", "ArrowDown", "ArrowUp", "ArrowDown"]) {
      name.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
      await settle();
    }
    expect(backend.executed().slice(before), "no find.set_cursor for a hidden list").toEqual([]);
    expect(
      byTestId("find-results").querySelector('[role="option"][aria-selected="true"]')?.getAttribute("data-testid"),
    ).toBe("find-hit-0");
  });
});
