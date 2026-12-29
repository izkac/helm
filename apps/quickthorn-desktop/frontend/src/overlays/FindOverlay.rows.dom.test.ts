/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 3.3 — result rows rendered for real:
 * filename first with a relative location from the submitted root, aligned
 * size / modified, a cursor that is independent of the match highlight, the
 * full path inspectable (tooltip) and copyable, hit identity carried into
 * Jump and the cursor, and bounded paging. Long and multibyte names keep
 * every character (truncation is the stylesheet's job, see
 * `FindOverlay.rows.source.test.ts`).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FIND_WINDOW_LEN } from "./find";
import {
  byTestId,
  clickTestId,
  key,
  mountFind,
  settle,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import type { FakeHit } from "./findTestBackend";

const writeText = vi.fn(async (_text: string) => undefined);

beforeEach(() => {
  writeText.mockClear();
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
});
afterEach(() => unmountAll());

const LONG_NAME = "家族の写真-とても長いファイル名-👨‍👩‍👧‍👦-résumé-2026-final-version.jpeg";

const HITS = [
  { path: "/search/logo.svg", size: 2048, mtime: 1_700_000_000 },
  { path: "/search/assets/brand/logo-dark.png", size: 5 * 1024 * 1024, mtime: 1_700_100_000 },
  { path: `/search/写真/${LONG_NAME}`, size: 10, mtime: null },
  { path: "/search/docs", is_dir: true, size: 0, mtime: 1_700_200_000 },
];

function rows(): HTMLElement[] {
  return [...byTestId("find-results").querySelectorAll<HTMLElement>('[role="option"]')];
}

function cell(row: HTMLElement, cls: string): string {
  return row.querySelector(`.${cls}`)?.textContent ?? "";
}

async function search(name: string, hits: FakeHit[] = HITS, extra: { session?: number } = {}) {
  const mounted = mountFind({ hits, activePanePath: "/search", session: extra.session ?? 12 });
  await settle();
  await typeInto("find-name-input", name);
  await clickTestId("find-start");
  return mounted;
}

describe("result rows", () => {
  it("lead with the file name, then the location relative to the submitted root", async () => {
    await search("logo");
    const [first, second, third, fourth] = rows() as [HTMLElement, HTMLElement, HTMLElement, HTMLElement];
    expect(cell(first, "find-overlay__hit-name")).toBe("logo.svg");
    expect(cell(first, "find-overlay__hit-location")).toBe("search");
    expect(cell(second, "find-overlay__hit-name")).toBe("logo-dark.png");
    expect(cell(second, "find-overlay__hit-location")).toBe("assets/brand");
    expect(cell(third, "find-overlay__hit-location")).toBe("写真");
    expect(cell(second, "find-overlay__hit-size")).toBe("5.0 MB");
    expect(cell(fourth, "find-overlay__hit-size")).toBe("—");
    expect(cell(third, "find-overlay__hit-modified")).toBe("—");
    expect(second.querySelector(".find-overlay__hit-main .find-overlay__hit-location")?.textContent).toBe("assets/brand");
    // Full path on hover for every row.
    expect(rows().map((row) => row.title)).toEqual(HITS.map((hit) => hit.path));
  });

  it("keep the submitted location basis while the draft root is edited", async () => {
    await search("logo");
    await typeInto("find-root-input", "/search/assets");
    expect(cell(rows()[1]!, "find-overlay__hit-location")).toBe("assets/brand");
  });

  it("keep every character of a long multibyte name", async () => {
    await search("final");
    const row = rows()[2]!;
    expect(cell(row, "find-overlay__hit-name")).toBe(LONG_NAME);
    expect(row.querySelector(".find-overlay__hit-name-tail")?.textContent).toBe(".jpeg");
    expect(row.title).toBe(`/search/写真/${LONG_NAME}`);
  });

  it("sorts through the shared results view when a heading is activated", async () => {
    await search("logo");
    await clickTestId("find-sort-size");
    expect(byTestId<HTMLSelectElement>("find-refine-sort").value).toBe("size:asc");
    await clickTestId("find-sort-size");
    expect(byTestId<HTMLSelectElement>("find-refine-sort").value).toBe("size:desc");
  });

  it("mark the match separately from the cursor", async () => {
    await search("logo");
    const [first, second] = rows() as [HTMLElement, HTMLElement];
    expect(first.classList.contains("find-overlay__hit--cursor")).toBe(true);
    expect(second.classList.contains("find-overlay__hit--cursor")).toBe(false);
    // Both rows carry the match; only one carries the cursor.
    expect(first.querySelector("mark")?.textContent).toBe("logo");
    expect(second.querySelector("mark")?.textContent).toBe("logo");
    // A wildcard search has no literal run to mark — the cursor still shows.
    unmountAll();
    await search("*.svg");
    expect(rows()[0]!.querySelector("mark")).toBeNull();
    expect(rows()[0]!.classList.contains("find-overlay__hit--cursor")).toBe(true);
  });
});

describe("hit identity", () => {
  it("click moves the cursor by hit id without jumping; Enter jumps to that hit", async () => {
    const { backend } = await search("logo", HITS, { session: 31 });
    backend.commands.length = 0;
    rows()[1]!.click();
    await settle();
    expect(rows()[1]!.getAttribute("aria-selected")).toBe("true");
    expect(backend.commands).toEqual([
      { Execute: { id: "find.set_cursor", args: { session: 31, hit: 1 } } },
    ]);
    await key(byTestId("find-results"), "Enter");
    expect(backend.commands.at(-1)).toEqual({
      Execute: { id: "find.jump", args: { session: 31, hit: 1 } },
    });
  });

  it("double-click jumps to the clicked hit", async () => {
    const { backend } = await search("logo", HITS, { session: 5 });
    rows()[2]!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    await settle();
    expect(backend.commands.at(-1)).toEqual({
      Execute: { id: "find.jump", args: { session: 5, hit: 2 } },
    });
  });

  it("copies the highlighted hit's full path", async () => {
    await search("logo");
    rows()[1]!.click();
    await settle();
    await clickTestId("find-copy-path");
    expect(writeText).toHaveBeenCalledWith("/search/assets/brand/logo-dark.png");
  });

  it("pages further hits from core, keeping ids, never more than one window", async () => {
    const hits = Array.from({ length: 120 }, (_, index) => ({ path: `/search/n/${index}.txt` }));
    const { backend } = await search("txt", hits);
    expect(rows()).toHaveLength(FIND_WINDOW_LEN);
    const list = byTestId("find-results");
    Object.defineProperty(list, "scrollHeight", { configurable: true, value: 2000 });
    Object.defineProperty(list, "clientHeight", { configurable: true, value: 400 });
    list.scrollTop = 1600;
    list.dispatchEvent(new Event("scroll"));
    await settle();
    expect(rows()).toHaveLength(FIND_WINDOW_LEN);
    expect(rows()[0]!.dataset.testid).toBe(`find-hit-${FIND_WINDOW_LEN}`);
    const last = backend.queries.at(-1) as { FindResults: { offset: number; len: number } };
    expect(last.FindResults).toMatchObject({ offset: FIND_WINDOW_LEN, len: FIND_WINDOW_LEN });
    // Jump names the hit by id — the first row of the second page is hit
    // 50, not row 0.
    await key(list, "ArrowDown");
    await key(list, "Enter");
    expect(backend.commands.at(-1)).toEqual({
      Execute: { id: "find.jump", args: { session: 12, hit: FIND_WINDOW_LEN + 1 } },
    });
  });
});
