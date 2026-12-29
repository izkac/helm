/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 7.6 — the result toolbar and F3 text context,
 * rendered for real (jsdom) over the real controller and a fake core session
 * (`desktop-find` "Collected matches can be narrowed and inspected";
 * `find-files` "Result refinement and inspection preserve hit identity").
 *
 * Refinement and sorting are core's (`find.refine`, `Query::FindResults`):
 * the fake core answers them over the whole collected set, so the dialog is
 * only proven to ASK for them — a filter must reach a hit past the first
 * page, which a frontend filter of the 50 rows on screen never could. The
 * preview is `Query::FindPreview`, read only when opened and addressed by
 * session + hit id; the fake core can hold those reads to prove a late
 * answer for an old cursor never replaces the current one.
 *
 * Every expected id, count and order is derived from the fixture below.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Query } from "../generated/api";
import { formatBytes } from "../panel/format";
import { FIND_REFINE_DEBOUNCE_MS, FIND_WINDOW_LEN } from "./find";
import {
  byTestId,
  clickTestId,
  key,
  maybeTestId,
  mountFind,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import { apiError, textPreview, type FakeHit } from "./findTestBackend";

afterEach(() => unmountAll());

const pad = (n: number) => String(n).padStart(2, "0");

/** 120 files in 12 folders, sizes rising with discovery, then one needle. */
const HITS: FakeHit[] = [
  ...Array.from({ length: 120 }, (_, index) => ({
    path: `/search/d${pad(Math.floor(index / 10))}/file${pad(index % 10)}.txt`,
    size: index + 1,
  })),
  { path: "/search/d11/zz-needle.txt", size: 121 },
];

const leaf = (path: string) => path.slice(path.lastIndexOf("/") + 1);

function rowIds(): number[] {
  return [...byTestId("find-results").querySelectorAll<HTMLElement>('[role="option"]')].map((row) =>
    Number(row.dataset.testid!.replace("find-hit-", "")),
  );
}

function cursorRow(): HTMLElement | null {
  return byTestId("find-results").querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
}

function footer(): string {
  return byTestId("find-footer").textContent?.trim() ?? "";
}

async function searched(options: Partial<Parameters<typeof mountFind>[0]> = {}) {
  const onClose = vi.fn();
  const mounted = mountFind({ hits: HITS, activePanePath: "/search", onClose, ...options });
  await settle();
  await typeInto("find-name-input", "txt");
  await clickTestId("find-start");
  return { ...mounted, onClose };
}

/** Apply the result filter now (Enter), without waiting out the debounce. */
async function refineTo(text: string) {
  await typeInto("find-refine-input", text);
  await key(byTestId("find-refine-input"), "Enter");
}

async function chooseSort(value: string) {
  const select = byTestId<HTMLSelectElement>("find-refine-sort");
  select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

function resultsQueries(queries: Query[]) {
  return queries.flatMap((q) => (typeof q === "object" && "FindResults" in q ? [q.FindResults] : []));
}

function previewQueries(queries: Query[]) {
  return queries.flatMap((q) => (typeof q === "object" && "FindPreview" in q ? [q.FindPreview] : []));
}

describe("a refused result filter", () => {
  const tooLong = () =>
    apiError(
      { InvalidFindCriteria: { field: "filter", problem: { kind: "too_long", max_bytes: 4096 } } },
      "the result filter is longer than 4096 bytes",
      "retry find.refine with a shorter filter",
    );

  it("says the text was not applied, next to the field, and keeps what is on screen", async () => {
    const { backend } = await searched();
    const before = rowIds();
    backend.setRefineFailure(tooLong());

    await refineTo("needle");

    const problem = byTestId("find-refine-error");
    expect(problem.textContent).toMatch(/not applied/i);
    expect(problem.textContent).toContain("longer than 4096 bytes");
    expect(problem.textContent, "core's command-shaped action stays out of the UI").not.toContain("find.refine");
    expect(problem.getAttribute("role")).toBe("alert");
    const input = byTestId("find-refine-input");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(input.getAttribute("aria-describedby")).toBe(problem.id);
    // The field keeps the typed text (marked), the rows and counts are core's
    // last answer: the whole collected set.
    expect((input as HTMLInputElement).value).toBe("needle");
    expect(rowIds()).toEqual(before);
    expect(byTestId("find-result-counts").textContent).not.toMatch(/ of /);
  });

  it("clears the marking when the text changes and when core accepts it", async () => {
    const { backend } = await searched();
    backend.setRefineFailure(tooLong());
    await refineTo("needle");
    expect(maybeTestId("find-refine-error")).not.toBeNull();

    // Typing again drops the stale complaint at once.
    await typeInto("find-refine-input", "need");
    expect(maybeTestId("find-refine-error")).toBeNull();
    expect(byTestId("find-refine-input").getAttribute("aria-invalid")).not.toBe("true");

    // Core accepts once the cause is gone.
    backend.setRefineFailure(null);
    await key(byTestId("find-refine-input"), "Enter");
    expect(maybeTestId("find-refine-error")).toBeNull();
    expect(backend.refines().at(-1)!.filter).toBe("need");
  });

  it("reports a refused sort the same way", async () => {
    const { backend } = await searched();
    backend.setRefineFailure(apiError("Vfs", "the search was replaced by another one"));

    await chooseSort("name:asc");

    expect(byTestId("find-refine-error").textContent).toContain("the search was replaced");
  });
});

describe("result filter", () => {
  it("reaches a hit beyond the first page through core, with filtered and collected counts", async () => {
    const { backend } = await searched();
    const needle = backend.hits.find((hit) => hit.name.includes("needle"))!;
    expect(rowIds()).toHaveLength(FIND_WINDOW_LEN);
    expect(rowIds(), "fixture: the needle is not on the first page").not.toContain(needle.hit);

    await refineTo("needle");

    expect(backend.refines().at(-1)).toEqual({
      session: backend.session,
      filter: "needle",
      sort: "discovery",
      descending: false,
    });
    const kept = backend.hits.filter((hit) => hit.path.toLowerCase().includes("needle"));
    expect(rowIds()).toEqual(kept.map((hit) => hit.hit));
    expect(byTestId("find-result-counts").textContent?.trim()).toBe(
      `${kept.length} of ${backend.hits.length} matches`,
    );
    expect(backend.starts(), "refining is not another search").toHaveLength(1);
    const label = byTestId("find-refine-input").getAttribute("aria-label") ?? "";
    expect(label, "labelled as narrowing the collected matches").toMatch(/collected/i);
  });

  it("waits for typing to pause before asking core, then asks once", async () => {
    const { backend } = await searched();
    await typeInto("find-refine-input", "ne");
    await typeInto("find-refine-input", "needle");
    expect(backend.refines(), "nothing is sent while typing").toHaveLength(0);
    await new Promise((resolve) => setTimeout(resolve, FIND_REFINE_DEBOUNCE_MS + 50));
    await settle();
    expect(backend.refines().map((args) => args.filter)).toEqual(["needle"]);
  });

  it("offers Clear result filter when no collected match fits, keeping the search and its total", async () => {
    const { backend } = await searched();
    const total = backend.hits.length;
    await refineTo("no-such-name");

    const empty = byTestId("find-refine-empty");
    expect(shown(empty)).toBe(true);
    expect(empty.textContent).toContain("no-such-name");
    expect(shown(byTestId("find-results")), "no empty list stands in for the message").toBe(false);
    expect(byTestId("find-result-counts").textContent?.trim()).toBe(`0 of ${total} matches`);
    expect(footer(), "the search's own total is kept").toContain(`${total} hits`);

    await clickTestId("find-refine-empty-clear");
    expect(backend.refines().at(-1)).toMatchObject({ filter: "" });
    expect(byTestId<HTMLInputElement>("find-refine-input").value).toBe("");
    expect(rowIds()).toEqual(backend.hits.slice(0, FIND_WINDOW_LEN).map((hit) => hit.hit));
    expect(maybeTestId("find-refine-empty")).toBeNull();
    expect(backend.starts()).toHaveLength(1);
    const sessions = new Set(resultsQueries(backend.queries).map((q) => q.session));
    expect([...sessions], "every page named the one search session").toEqual([backend.session]);
  });
});

describe("result sort", () => {
  it("asks core to sort and keeps the cursor on its hit, on the page that holds it", async () => {
    const { backend } = await searched();
    const chosen = backend.hits[3]!;
    byTestId(`find-hit-${chosen.hit}`).click();
    await settle();

    await chooseSort("size:desc");

    expect(backend.refines().at(-1)).toEqual({
      session: backend.session,
      filter: "",
      sort: "size",
      descending: true,
    });
    const order = [...backend.hits].sort((a, b) => b.size - a.size || a.hit - b.hit);
    const position = order.findIndex((hit) => hit.hit === chosen.hit);
    const offset = Math.floor(position / FIND_WINDOW_LEN) * FIND_WINDOW_LEN;
    expect(offset, "fixture: the sort moves the cursor's hit off the first page").toBeGreaterThan(0);
    expect(rowIds()).toEqual(order.slice(offset, offset + FIND_WINDOW_LEN).map((hit) => hit.hit));
    expect(cursorRow()?.dataset.testid).toBe(`find-hit-${chosen.hit}`);
    expect(byTestId("find-page-range").textContent?.trim()).toBe(
      `${offset + 1}–${Math.min(offset + FIND_WINDOW_LEN, order.length)} of ${order.length}`,
    );
  });
});

describe("paging", () => {
  it("moves backward as well as forward, by buttons and by keys", async () => {
    const { backend } = await searched();
    const page = (n: number) => backend.hits.slice(n * FIND_WINDOW_LEN, (n + 1) * FIND_WINDOW_LEN).map((h) => h.hit);
    expect(byTestId<HTMLButtonElement>("find-page-prev").disabled).toBe(true);

    await clickTestId("find-page-next");
    expect(rowIds()).toEqual(page(1));
    await clickTestId("find-page-prev");
    expect(rowIds()).toEqual(page(0));

    const list = byTestId("find-results");
    const last = page(0).at(-1)!;
    byTestId(`find-hit-${last}`).click();
    await settle();
    await key(list, "ArrowDown");
    expect(rowIds(), "ArrowDown past the last row turns the page").toEqual(page(1));
    expect(cursorRow()?.dataset.testid).toBe(`find-hit-${page(1)[0]}`);
    await key(list, "ArrowUp");
    expect(rowIds(), "ArrowUp past the first row turns back").toEqual(page(0));
    expect(cursorRow()?.dataset.testid).toBe(`find-hit-${last}`);

    await key(list, "PageDown");
    await key(list, "PageDown");
    expect(rowIds()).toEqual(page(2));
    expect(byTestId<HTMLButtonElement>("find-page-next").disabled, "the last page").toBe(true);
    await key(list, "PageUp");
    expect(rowIds()).toEqual(page(1));
  });

  it("re-requests the current view when a pinned page's view has moved on, never mixing pages", async () => {
    const { backend } = await searched();
    backend.bumpView();
    const before = resultsQueries(backend.queries).length;

    await clickTestId("find-page-next");

    const asked = resultsQueries(backend.queries).slice(before);
    expect(asked[0], "the page names the view it continues").toMatchObject({ offset: FIND_WINDOW_LEN, view: 1 });
    expect(asked[1], "then asks the current view for the same place").toMatchObject({ offset: FIND_WINDOW_LEN });
    expect(asked[1]!.view ?? null).toBeNull();
    expect(rowIds()).toEqual(
      backend.hits.slice(FIND_WINDOW_LEN, 2 * FIND_WINDOW_LEN).map((hit) => hit.hit),
    );
    expect(maybeTestId("find-stale")).toBeNull();
    expect(maybeTestId("find-error")).toBeNull();
  });
});

describe("F3 text context", () => {
  const first = HITS[0]!.path;

  it("is read only when opened, for the highlighted hit, with its path, lines and match", async () => {
    const lines = ["alpha", "the needle is here", "omega"];
    const scanned = 256 * 1024;
    const content = { ...textPreview(lines, { first: 4, matchLine: 5, match: "needle" }), scan_complete: false };
    const { backend } = await searched({
      previews: { [first]: { content: { ...content, scanned_bytes: scanned } as typeof content } },
    });
    expect(previewQueries(backend.queries), "no read before the preview is opened").toHaveLength(0);
    expect(maybeTestId("find-preview")).toBeNull();

    await key(byTestId("find-results"), "F3");

    expect(previewQueries(backend.queries)).toEqual([{ session: backend.session, hit: 0 }]);
    const panel = byTestId("find-preview");
    expect(byTestId("find-preview-path").textContent?.trim()).toBe(first);
    const shownLines = [...byTestId("find-preview-lines").querySelectorAll("[data-line]")].map(
      (line) => line.querySelector(".find-overlay__preview-text")?.textContent,
    );
    expect(shownLines).toEqual(lines);
    expect(panel.querySelector("mark")?.textContent).toBe("needle");
    expect(byTestId("find-preview-location").textContent).toContain(`Line ${5 + 1}`);
    const bounds = byTestId("find-preview-bounds").textContent ?? "";
    expect(bounds, "the lines shown").toContain(`Lines ${4 + 1}–${4 + lines.length}`);
    expect(bounds, "the read bound is stated").toContain(`first ${formatBytes(scanned)}`);
    expect(byTestId("find-preview-toggle").getAttribute("aria-expanded")).toBe("true");
  });

  it("never lets a late answer for an old cursor replace the current hit's context", async () => {
    const { backend } = await searched();
    const gate = backend.holdPreviews();
    const list = byTestId("find-results");
    await key(list, "F3");
    await key(list, "ArrowDown");
    expect(gate.pending()).toEqual([0, 1]);

    gate.release(1);
    await settle();
    expect(byTestId("find-preview-path").textContent?.trim()).toBe(backend.hits[1]!.path);

    gate.release(0);
    await settle();
    expect(byTestId("find-preview-path").textContent?.trim()).toBe(backend.hits[1]!.path);
    expect(byTestId("find-preview").textContent).not.toContain(backend.hits[0]!.path);
  });

  it("shows the new hit as loading, not the old hit's answer that lands first", async () => {
    const { backend } = await searched();
    const gate = backend.holdPreviews();
    const list = byTestId("find-results");
    await key(list, "F3");
    await key(list, "ArrowDown");

    gate.release(0);
    await settle();
    expect(shown(byTestId("find-preview-loading"))).toBe(true);
    expect(byTestId("find-preview").textContent).not.toContain(`contents of ${backend.hits[0]!.path}`);

    gate.release(1);
    await settle();
    expect(byTestId("find-preview").textContent).toContain(`contents of ${backend.hits[1]!.path}`);
  });

  it("says a file changed since the search instead of passing its text off as what matched", async () => {
    await searched({ previews: { [first]: { changed: true, content: textPreview(["rewritten"]) } } });
    await key(byTestId("find-results"), "F3");
    expect(byTestId("find-preview-changed").textContent).toMatch(/changed since the search/i);
  });

  it("explains an unsupported file and keeps Open containing folder", async () => {
    const { backend, onClose } = await searched({
      previews: { [first]: { content: { kind: "unsupported", reason: "binary" } } },
    });
    await key(byTestId("find-results"), "F3");
    expect(byTestId("find-preview-unsupported").textContent).toMatch(/binary/i);
    expect(maybeTestId("find-preview-lines")).toBeNull();

    await clickTestId("find-preview-open-folder");
    const jump = backend.commands.flatMap((command) => {
      const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute;
      return call?.id === "find.jump" ? [call.args] : [];
    });
    expect(jump).toEqual([{ session: backend.session, hit: 0 }]);
    expect(onClose).toHaveBeenCalledWith(true, null);
  });

  it("names why an unreadable file has no text, keeping Open containing folder", async () => {
    await searched({
      previews: {
        [first]: { content: { kind: "unreadable", failure: apiError("Vfs", "permission denied") as never } },
      },
    });
    await key(byTestId("find-results"), "F3");
    expect(byTestId("find-preview-unreadable").textContent).toContain("permission denied");
    expect(shown(byTestId("find-preview-open-folder"))).toBe(true);
  });

  it.each(["advanced", "saved"])("lets Escape close the visible preview on %s before the dialog", async (tab) => {
    const { onClose } = await searched();
    document.querySelector<HTMLElement>(".find-overlay__views")!.style.display = "none";
    document.getElementById(`find-tab-${tab}`)!.click();
    await settle();
    const list = byTestId("find-results");
    list.focus();
    await key(list, "F3");
    expect(shown(byTestId("find-preview"))).toBe(true);
    byTestId("find-preview-close").focus();
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    byTestId("find-preview-close").dispatchEvent(escape);
    await settle();
    expect(escape.defaultPrevented).toBe(true);
    expect(maybeTestId("find-preview")).toBeNull();
    expect(document.activeElement).toBe(list);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("leaves Escape to the dialog when narrow Criteria hides the preview", async () => {
    await searched();
    document.querySelector<HTMLElement>(".find-overlay__views")!.style.display = "flex";
    await key(byTestId("find-results"), "F3");
    expect(shown(byTestId("find-preview"))).toBe(true);
    document.getElementById("find-view-criteria")!.click();
    await settle();
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    byTestId("find-name-input").dispatchEvent(escape);
    expect(escape.defaultPrevented).toBe(false);
  });

  it("closes first on Escape, returning focus to its trigger with results intact", async () => {
    const { onClose } = await searched();
    const toggle = byTestId<HTMLButtonElement>("find-preview-toggle");
    const list = byTestId("find-results");
    byTestId("find-hit-2").click();
    await settle();
    list.scrollTop = 40;
    const rowsBefore = rowIds();
    toggle.focus();
    toggle.click();
    await settle();
    expect(shown(byTestId("find-preview"))).toBe(true);
    // Focus moved into the preview (its own control) before Escape.
    byTestId("find-preview-close").focus();

    const first = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    byTestId("find-preview-close").dispatchEvent(first);
    await settle();
    expect(first.defaultPrevented, "the preview took the Escape").toBe(true);
    expect(maybeTestId("find-preview")).toBeNull();
    expect(document.activeElement).toBe(toggle);
    expect(byTestId<HTMLDialogElement>("find-overlay").open, "the dialog stays open").toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    expect(rowIds()).toEqual(rowsBefore);
    expect(cursorRow()?.dataset.testid).toBe("find-hit-2");
    expect(list.scrollTop, "the result scroll is kept").toBe(40);

    const second = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    toggle.dispatchEvent(second);
    expect(second.defaultPrevented, "with the preview closed, Escape is the dialog's").toBe(false);
  });

  it("returns focus to the result list when F3 opened it there", async () => {
    await searched();
    const list = byTestId("find-results");
    list.focus();
    await key(list, "F3");
    expect(shown(byTestId("find-preview"))).toBe(true);
    expect(document.activeElement, "opening leaves focus on the rows").toBe(list);

    // Closed from inside the preview: focus goes back to the rows.
    byTestId("find-preview-close").focus();
    await clickTestId("find-preview-close");
    expect(maybeTestId("find-preview")).toBeNull();
    expect(document.activeElement).toBe(list);

    await key(list, "F3");
    byTestId("find-preview-close").focus();
    await key(byTestId("find-preview-close"), "Escape");
    expect(maybeTestId("find-preview")).toBeNull();
    expect(document.activeElement).toBe(list);
  });
});

// Keep the fixture honest: the needle really is past the first window.
describe("fixture", () => {
  it("puts one needle after the first page", () => {
    const needle = HITS.findIndex((hit) => leaf(hit.path).includes("needle"));
    expect(needle).toBeGreaterThanOrEqual(FIND_WINDOW_LEN);
  });
});
