/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 7.7 — the Search page's locations and file
 * types, the compact submitted summaries, retained state across a Load, and
 * the Show in pane scope note, rendered for real (jsdom) over the real
 * controller and a fake core.
 *
 * - Search in becomes an editable list for a custom search: add a typed
 *   folder or either pane's folder, remove one, at most 16, bad paths refused
 *   inline, a core refusal of `roots[i]` shown on row i, a remote folder as
 *   its readable location with the real path to copy, repeats flagged.
 * - Pane scopes stay scopes; core resolves them when the search is submitted.
 * - File type ticks several of core's extension groups.
 * - The results header names 3 folders / the pane scope of the SUBMITTED
 *   search, apart from the edited draft.
 * - Loading a saved search changes only the draft: rows, cursor and the
 *   list's scroll offset stay.
 * - Show in pane says it feeds every collected match.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CoreError } from "../coreError";
import type { FindCriteriaDraft, RemoteRouteIdentity } from "../generated/api";

import { FIND_MAX_ROOTS, showInPaneDescription, validateRootPath } from "./find";
import {
  byTestId,
  clickTestId,
  key,
  maybeTestId,
  mountFind,
  mountWith,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import { draftFromArgs } from "./findTestBackend";

const pickFolder = vi.hoisted(() => vi.fn<() => Promise<string | null>>());
vi.mock("../api", async (original) => ({ ...(await original<typeof import("../api")>()), pickFolder }));

const writeText = vi.fn(async (_text: string) => undefined);

beforeEach(() => {
  writeText.mockClear();
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
});
afterEach(() => unmountAll());

const HITS = [{ path: "/search/a.txt" }, { path: "/search/sub/b.txt" }, { path: "/other/c.txt" }];

const NAS: RemoteRouteIdentity = {
  protocol: "sftp",
  host: "nas",
  port: 22,
  username: "irena",
  root: "/",
  relative_path: "srv/photos",
};
const NAS_PATH = "/run/user/1000/gvfs/sftp:host=nas,user=irena/srv/photos";

const GROUPS = [
  { id: "images", label: "Images", extensions: ["png", "jpg"] },
  { id: "documents", label: "Documents", extensions: ["pdf"] },
  { id: "code", label: "Source code", extensions: ["rs", "ts"] },
];

const PANES = { active: { path: "/search" }, other: { path: "/other" } };

async function mounted(options: Partial<Parameters<typeof mountFind>[0]> = {}) {
  const result = mountFind({ hits: HITS, activePanePath: "/search", panes: PANES, groups: GROUPS, ...options });
  await settle();
  return result;
}

async function change(id: string, value: string): Promise<void> {
  const control = byTestId<HTMLSelectElement | HTMLInputElement>(id);
  control.value = value;
  control.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

/** Type a folder into Search in and add it to the list, the way a user does. */
async function addTyped(path: string): Promise<void> {
  await typeInto("find-root-input", path);
  await clickTestId("find-root-add");
}

function rows(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('[data-testid="find-loaded-roots"] > li')];
}

function listed(): string[] {
  return rows().map((row) => row.dataset.path ?? "");
}

/** Emulate Chromium: a hidden scroller loses its offset. */
function emulateHiddenScrollReset(): () => void {
  const observer = new MutationObserver(() => {
    const list = maybeTestId("find-results");
    if (list != null && !shown(list)) list.scrollTop = 0;
  });
  observer.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["hidden"] });
  return () => observer.disconnect();
}

function rowCount(): number {
  return byTestId("find-results").querySelectorAll('[role="option"]').length;
}

describe("Search in", () => {
  it("rebinds Current folder on reopen without changing the last submitted search", async () => {
    const { controller, backend, unmount } = await mounted();
    await typeInto("find-name-input", "report");
    await clickTestId("find-start");
    await clickTestId("find-close");
    unmount();

    mountWith(controller, { activePanePath: "/archive", resumeOnMount: true });
    await settle();
    expect(byTestId<HTMLInputElement>("find-root-input").value).toBe("/archive");
    expect(controller.snapshot().draftChanged).toBe(true);
    expect(backend.starts()).toEqual([{ name: "report", root: "/search" }]);
    await clickTestId("find-start");
    expect(backend.starts()[1]).toEqual({ name: "report", root: "/archive" });
  });

  it("sends the active Windows directory or the typed drive path to core", async () => {
    const host = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Windows NT");
    try {
      const { backend } = await mounted({ activePanePath: "/S/Archive" });
      expect(byTestId<HTMLInputElement>("find-root-input").value).toBe("S:\\Archive");
      await typeInto("find-name-input", "report");
      await clickTestId("find-start");
      await typeInto("find-root-input", "D:\\Reports");
      await clickTestId("find-start");
      expect(backend.starts().map(args => args.root)).toEqual(["/S/Archive", "/D/Reports"]);
    } finally {
      host.mockRestore();
    }
  });

  it("keeps a typed location on reopen and lets the user browse or return to the pane", async () => {
    const { controller, backend, unmount } = await mounted();
    await typeInto("find-name-input", "report");
    await typeInto("find-root-input", "/typed");
    await clickTestId("find-close");
    unmount();

    mountWith(controller, { activePanePath: "/archive", resumeOnMount: true });
    await settle();
    const root = byTestId<HTMLInputElement>("find-root-input");
    expect(root.value).toBe("/typed");
    pickFolder.mockResolvedValueOnce(null).mockResolvedValueOnce("/chosen");
    await clickTestId("find-root-browse");
    expect(root.value).toBe("/typed");
    await clickTestId("find-root-browse");
    expect(root.value).toBe("/chosen");
    expect(backend.starts()).toEqual([]);
    await clickTestId("find-start");
    expect(backend.starts()[0]).toEqual({ name: "report", root: "/chosen" });
    await clickTestId("find-root-current");
    expect(root.value).toBe("/archive");
  });

  it("keeps the path editable if the system picker cannot open", async () => {
    await mounted();
    pickFolder.mockRejectedValueOnce(new Error("unavailable"));
    await clickTestId("find-root-browse");
    expect(byTestId("find-root-error").textContent).toContain("Type a path");
    await typeInto("find-root-input", "/typed");
    expect(maybeTestId("find-root-error")).toBeNull();
  });

  it("browses from Current folder and adds more folders without replacing the list", async () => {
    const { controller } = await mounted();
    pickFolder.mockResolvedValueOnce("/chosen").mockResolvedValueOnce("/another");
    await clickTestId("find-root-browse");
    expect(controller.snapshot().form.scope).toBe("custom");
    expect(controller.snapshot().form.root).toBe("/chosen");
    await clickTestId("find-root-add");
    await clickTestId("find-root-browse");
    expect(listed()).toEqual(["/chosen", "/another"]);
  });
});

describe("the custom folder list", () => {
  it("adds typed folders with the button or Enter, and searches exactly those", async () => {
    const { backend } = await mounted();
    await typeInto("find-name-input", "txt");
    await addTyped("/a");
    expect(listed()).toEqual(["/a"]);
    // The folder's own name leads, whole; where it lives follows.
    expect(rows()[0]!.querySelector(".find-overlay__loaded-name")?.textContent).toBe("a");
    expect(rows()[0]!.querySelector(".find-overlay__loaded-parent")?.textContent).toBe("/");
    expect(byTestId<HTMLInputElement>("find-root-input").value, "the field is ready for the next folder").toBe("");

    await typeInto("find-root-input", "/b");
    await key(byTestId("find-root-input"), "Enter");
    expect(listed()).toEqual(["/a", "/b"]);
    expect(backend.starts(), "Enter in list mode adds, it does not search").toEqual([]);
    expect(byTestId("find-roots-count").textContent).toBe("2 folders");

    await clickTestId("find-start");
    expect(backend.starts()).toEqual([
      { name: "txt", scope: "custom", roots: [{ path: "/a" }, { path: "/b" }] },
    ]);
  });

  it("adds the active pane's and the other pane's folder, keeping the folder already in Search in", async () => {
    const { backend } = await mounted();
    await change("find-scope", "custom");
    expect(byTestId<HTMLInputElement>("find-root-input").value, "prefilled with the active folder").toBe("/search");

    await clickTestId("find-root-add-other");
    expect(listed()).toEqual(["/search", "/other"]);
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
    expect(backend.starts()[0]).toEqual({
      name: "txt",
      scope: "custom",
      roots: [{ path: "/search" }, { path: "/other" }],
    });
  });

  it("offers each pane's folder only when that pane shows one", async () => {
    await mounted({ panes: { active: { path: "/search" }, other: null } });
    await change("find-scope", "custom");
    const other = byTestId<HTMLButtonElement>("find-root-add-other");
    expect(other.disabled).toBe(true);
    expect(other.title).toMatch(/other pane/i);
    expect(byTestId<HTMLButtonElement>("find-root-add-active").disabled).toBe(false);
  });

  it("shows a remote pane folder as its location, with the real path to inspect and copy", async () => {
    const { backend } = await mounted({ panes: { active: { path: "/search" }, other: { path: NAS_PATH, remote: NAS } } });
    await change("find-scope", "custom");
    await clickTestId("find-root-add-other");

    const row = rows()[1]!;
    expect(row.dataset.path).toBe(NAS_PATH);
    // The folder leads (5.3 finding 7); the full location is the label's tooltip.
    expect(row.querySelector(".find-overlay__loaded-name")?.textContent).toBe("photos");
    expect(row.querySelector(".find-overlay__loaded-parent")?.textContent).toBe("SFTP · irena@nas");
    expect(row.querySelector<HTMLElement>(".find-overlay__loaded-path")?.title).toBe("SFTP · irena@nas · photos");
    expect(row.title).toBe(NAS_PATH);
    row.querySelector<HTMLElement>('[data-testid="find-root-copy"]')!.click();
    await settle();
    expect(writeText).toHaveBeenCalledWith(NAS_PATH);

    await clickTestId("find-start");
    expect(backend.starts()[0]!.roots).toEqual([{ path: "/search" }, { path: NAS_PATH, remote: NAS }]);
  });

  it("refuses `.`/`..` and relative paths inline, naming the reason, adding nothing", async () => {
    const { backend } = await mounted();
    await addTyped("/a");
    for (const bad of ["/a/../b", "/a/./b", "docs", "   "]) {
      await typeInto("find-root-input", bad);
      await clickTestId("find-root-add");
      const input = byTestId<HTMLInputElement>("find-root-input");
      const error = byTestId("find-root-error");
      expect(error.textContent, bad).toBe(validateRootPath(bad.trim()));
      expect(input.getAttribute("aria-invalid")).toBe("true");
      expect(input.getAttribute("aria-describedby")).toBe(error.id);
      expect(listed(), "nothing was added").toEqual(["/a"]);
    }
    expect(backend.starts()).toEqual([]);

    await typeInto("find-root-input", "/good");
    await clickTestId("find-root-add");
    expect(listed()).toEqual(["/a", "/good"]);
    expect(maybeTestId("find-root-error"), "a good add clears the refusal").toBeNull();
  });

  it("stops at the limit and says so", async () => {
    await mounted();
    for (let index = 0; index < FIND_MAX_ROOTS; index += 1) await addTyped(`/f${index}`);
    expect(listed()).toHaveLength(FIND_MAX_ROOTS);
    const limit = byTestId("find-roots-limit");
    expect(limit.textContent).toContain(String(FIND_MAX_ROOTS));
    expect(byTestId<HTMLButtonElement>("find-root-add").disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>("find-root-add-active").disabled).toBe(true);
    expect(byTestId<HTMLButtonElement>("find-root-add-other").disabled).toBe(true);

    // Enter cannot get past it either.
    await typeInto("find-root-input", "/one/too/many");
    await key(byTestId("find-root-input"), "Enter");
    expect(listed()).toHaveLength(FIND_MAX_ROOTS);
    expect(byTestId("find-root-error").textContent).toContain(String(FIND_MAX_ROOTS));

    // One removed, and there is room again.
    rows()[3]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!.click();
    await settle();
    expect(listed()).toHaveLength(FIND_MAX_ROOTS - 1);
    expect(maybeTestId("find-roots-limit")).toBeNull();
    expect(byTestId<HTMLButtonElement>("find-root-add").disabled).toBe(false);
  });

  it("flags a repeated folder and one inside another, still searching what is listed", async () => {
    const { backend } = await mounted();
    await typeInto("find-name-input", "txt");
    for (const path of ["/a", "/b", "/a/", "/a/x", "/ab"]) await addTyped(path);
    const notes = rows().map((row) => row.querySelector('[data-testid="find-root-note"]')?.textContent ?? "");
    expect(notes[0]).toBe("");
    expect(notes[1]).toBe("");
    expect(notes[2]).toMatch(/already listed/i);
    expect(notes[3]).toMatch(/inside \/a\b/);
    expect(notes[4], "a sibling that shares a name prefix is not nested").toBe("");
    await clickTestId("find-start");
    expect(backend.starts()[0]!.roots).toEqual(["/a", "/b", "/a", "/a/x", "/ab"].map((path) => ({ path })));
  });

  it("removes exactly the row it is on", async () => {
    const { backend } = await mounted();
    await typeInto("find-name-input", "txt");
    for (const path of ["/a", "/b", "/c"]) await addTyped(path);
    const remove = rows()[1]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!;
    expect(remove.getAttribute("aria-label")).toBe("Remove /b");
    remove.click();
    await settle();
    expect(listed()).toEqual(["/a", "/c"]);
    await clickTestId("find-start");
    expect(backend.starts()[0]!.roots).toEqual([{ path: "/a" }, { path: "/c" }]);
  });

  it("does not silently drop text left in Search in beside a list", async () => {
    const { backend } = await mounted();
    await typeInto("find-name-input", "txt");
    await addTyped("/a");
    await typeInto("find-root-input", "/half");
    expect(listed(), "typing beside a list keeps the list").toEqual(["/a"]);
    await clickTestId("find-start");

    expect(backend.starts()).toEqual([]);
    const input = byTestId<HTMLInputElement>("find-root-input");
    expect(byTestId("find-root-error").textContent).toContain("/half");
    expect(document.activeElement).toBe(input);
  });

  it("puts core's refusal of roots[i] on row i and keeps the results on screen", async () => {
    const { backend } = await mounted({
      refuse: (args) => {
        const roots = (args.roots ?? []) as { path: string }[];
        const at = roots.findIndex((entry) => entry.path === "/missing");
        return at < 0
          ? null
          : new CoreError({
              kind: { InvalidFindCriteria: { field: `roots[${at}].path`, problem: { kind: "invalid_value" } } },
              reason: "this folder does not exist",
            });
      },
    });
    await typeInto("find-name-input", "txt");
    await addTyped("/a");
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);
    const before = rowCount();
    expect(before).toBe(HITS.length);

    await addTyped("/b");
    await addTyped("/missing");
    await clickTestId("find-start");

    expect(backend.starts()).toHaveLength(2);
    const errors = rows().map((row) => row.querySelector('[data-testid="find-root-row-error"]')?.textContent ?? "");
    expect(errors).toEqual(["", "", "this folder does not exist"]);
    expect(maybeTestId("find-root-error"), "it is the row's, not the field's").toBeNull();
    expect(document.activeElement).toBe(rows()[2]!.querySelector('[data-testid="find-root-remove"]'));
    expect(rowCount(), "the results stay").toBe(before);

    rows()[2]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!.click();
    await settle();
    expect(rows().flatMap((row) => [...row.querySelectorAll('[data-testid="find-root-row-error"]')])).toEqual([]);
  });

  it("leaves the list when another scope is chosen, and pane scopes stay scopes", async () => {
    const { backend } = await mounted({ selectedCount: 2 });
    await typeInto("find-name-input", "txt");
    await addTyped("/a");
    await change("find-scope", "both_panes");
    expect(maybeTestId("find-loaded-roots")).toBeNull();
    expect(byTestId("find-scope-folders").textContent).toContain("/search");
    expect(byTestId("find-scope-folders").textContent).toContain("/other");
    await clickTestId("find-start");
    expect(backend.starts().at(-1)).toEqual({ name: "txt", scope: "both_panes" });

    await change("find-scope", "selected_folders");
    await clickTestId("find-start");
    expect(backend.starts().at(-1)).toEqual({ name: "txt", scope: "selected_folders" });
  });

  it("edits the roots a saved search loaded, and searches the edited list", async () => {
    const saved: FindCriteriaDraft = draftFromArgs({
      name: "*.md",
      scope: "custom",
      roots: [{ path: "/docs" }, { path: "/logs" }],
    });
    const { backend } = await mounted({ saved: [{ name: "Two", criteria: saved }] });
    byTestId("find-tab-saved").click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="find-saved-row"] [data-testid="find-saved-load"]')!.click();
    await settle();
    expect(listed()).toEqual(["/docs", "/logs"]);

    rows()[0]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!.click();
    await settle();
    await addTyped("/notes");
    expect(listed()).toEqual(["/logs", "/notes"]);
    await clickTestId("find-start");
    expect(backend.starts()[0]).toMatchObject({ scope: "custom", roots: [{ path: "/logs" }, { path: "/notes" }] });
  });
});

describe("file type", () => {
  it("ticks several of core's groups and sends them all", async () => {
    const { backend } = await mounted();
    await typeInto("find-name-input", "x");
    const toggle = byTestId("find-file-type");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(maybeTestId("find-file-type-options")).toBeNull();
    toggle.click();
    await settle();
    expect(toggle.getAttribute("aria-expanded")).toBe("true");

    byTestId<HTMLInputElement>("find-file-type-option-images").click();
    await settle();
    byTestId<HTMLInputElement>("find-file-type-option-code").click();
    await settle();
    expect(toggle.textContent?.trim()).toBe("Images, Source code");
    await clickTestId("find-start");
    expect(backend.starts()[0]).toMatchObject({ extension_groups: ["images", "code"] });

    byTestId<HTMLInputElement>("find-file-type-option-images").click();
    await settle();
    expect(toggle.textContent?.trim()).toBe("Source code");
    await clickTestId("find-file-type-clear");
    expect(toggle.textContent?.trim()).toBe("Any type");
    await clickTestId("find-start");
    expect(backend.starts().at(-1)).not.toHaveProperty("extension_groups");
  });

  it("does not count as an Advanced option, however many types are ticked", async () => {
    await mounted();
    byTestId("find-file-type").click();
    await settle();
    for (const id of ["images", "documents", "code"]) {
      byTestId<HTMLInputElement>(`find-file-type-option-${id}`).click();
      await settle();
    }
    expect(byTestId("find-file-type").textContent?.trim()).toBe("3 types");
    expect(byTestId("find-advanced-toggle").textContent?.trim()).toBe("Advanced");
  });

  it("consumes Escape to close its own list before the dialog sees it", async () => {
    await mounted();
    const toggle = byTestId("find-file-type");
    toggle.click();
    await settle();
    const first = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    byTestId("find-file-type-option-images").dispatchEvent(first);
    await settle();
    expect(first.defaultPrevented, "the list took the Escape").toBe(true);
    expect(maybeTestId("find-file-type-options")).toBeNull();
    expect(document.activeElement).toBe(toggle);

    const second = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    toggle.dispatchEvent(second);
    expect(second.defaultPrevented, "with the list closed, Escape is the dialog's").toBe(false);
  });

  it("keeps a type core no longer offers visible and ticked, so it is never sent unseen", async () => {
    const retired = draftFromArgs({ name: "x", extension_groups: ["retired", "images"] });
    await mounted({ saved: [{ name: "Old", criteria: retired }] });
    byTestId("find-tab-saved").click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="find-saved-row"] [data-testid="find-saved-load"]')!.click();
    await settle();
    byTestId("find-file-type").click();
    await settle();
    const box = byTestId<HTMLInputElement>("find-file-type-option-retired");
    expect(box.checked).toBe(true);
    expect(box.closest("label")?.textContent).toMatch(/retired/);
    expect(box.closest("label")?.textContent).toMatch(/not offered/i);
  });
});

describe("submitted summaries", () => {
  it("names the folders of a custom search by count, apart from the edited draft", async () => {
    const { backend } = await mounted({ roots: ["/a", "/b", "/c"] });
    await typeInto("find-name-input", "txt");
    for (const path of ["/a", "/b", "/c"]) await addTyped(path);
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);

    const location = byTestId("find-submitted-location");
    expect(location.textContent).toBe("3 folders");
    expect(location.title).toBe("/a\n/b\n/c");
    await clickTestId("find-copy-location");
    expect(writeText).toHaveBeenCalledWith("/a\n/b\n/c");

    // The draft changes; the results keep the submitted label.
    rows()[2]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!.click();
    await settle();
    expect(byTestId("find-submitted-location").textContent).toBe("3 folders");
    expect(byTestId("find-draft-changed")).toBeTruthy();
    expect(byTestId("find-roots-count").textContent).toBe("2 folders");
  });

  it("names a pane-scope search by its scope", async () => {
    await mounted({ roots: ["/search", "/other"] });
    await typeInto("find-name-input", "txt");
    await change("find-scope", "both_panes");
    await clickTestId("find-start");
    expect(byTestId("find-submitted-location").textContent).toBe("Both pane folders");
    expect(byTestId("find-submitted-location").title).toBe("/search\n/other");
  });

  it("keeps a single folder's own name", async () => {
    await mounted({ roots: ["/search"] });
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
    expect(byTestId("find-submitted-location").textContent).toBe("/search");
  });
});

describe("Load keeps the results", () => {
  it("changes only the draft: rows, cursor and scroll offset stay", async () => {
    const many = Array.from({ length: 30 }, (_, index) => ({ path: `/search/f${index}.txt` }));
    const multi: FindCriteriaDraft = draftFromArgs({
      name: "*.rs",
      scope: "custom",
      roots: [{ path: "/docs" }, { path: "/logs" }],
      extension_groups: ["documents", "images"],
    });
    const stop = emulateHiddenScrollReset();
    try {
    const { backend, controller } = await mounted({ hits: many, saved: [{ name: "Multi", criteria: multi }] });
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
    const list = byTestId("find-results");
    await key(list, "ArrowDown");
    await key(list, "ArrowDown");
    const cursorRow = () =>
      [...list.querySelectorAll('[role="option"]')]
        .filter((row) => row.getAttribute("aria-selected") === "true")
        .map((row) => row.getAttribute("data-testid"));
    expect(cursorRow()).toEqual(["find-hit-2"]);
    list.scrollTop = 90;
    const before = controller.snapshot();

    byTestId("find-tab-saved").click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="find-saved-row"] [data-testid="find-saved-load"]')!.click();
    await settle();

    // The draft now holds the loaded criteria ...
    expect(byTestId<HTMLInputElement>("find-name-input").value).toBe("*.rs");
    expect(listed()).toEqual(["/docs", "/logs"]);
    expect(byTestId("find-file-type").textContent?.trim()).toBe("Documents, Images");
    // ... and the results are exactly what they were. (jsdom counts as the
    // narrow layout, where Criteria is in front after a Load: open Results.)
    expect(list.scrollTop, "the results remain visible on Saved").toBe(90);
    document.getElementById("find-view-results")!.click();
    await settle();
    expect(shown(byTestId("find-results"))).toBe(true);
    expect(rowCount()).toBe(many.length);
    expect(cursorRow()).toEqual(["find-hit-2"]);
    expect(list.scrollTop).toBe(90);
    expect(backend.starts()).toHaveLength(1);
    const after = controller.snapshot();
    expect(after.session).toBe(before.session);
    expect(after.cursorHit).toBe(before.cursorHit);
    expect(after.query).toEqual(before.query);
    expect(byTestId("find-submitted-summary").textContent).toContain("txt");
    expect(byTestId("find-draft-changed")).toBeTruthy();
    } finally {
      stop();
    }
  });
});

describe("Show in pane", () => {
  it("is named for what it does and says it feeds every collected match", async () => {
    // More hits than one page holds, so "collected" and "listed" differ.
    const many = Array.from({ length: 60 }, (_, index) => ({ path: `/search/f${index}.txt` }));
    const { backend } = await mounted({ hits: many });
    await typeInto("find-name-input", "f");
    await clickTestId("find-start");
    const listedNow = rowCount();
    const collected = many.length;
    expect(listedNow, "the fixture spans more than one window").toBeLessThan(collected);

    const button = byTestId("find-feed");
    expect(button.textContent?.trim()).toBe("Show in pane");
    const description = showInPaneDescription(collected);
    expect(description).toContain(String(collected));
    expect(description).not.toContain(String(listedNow));
    expect(button.title).toBe(description);
    const describedBy = button.getAttribute("aria-describedby");
    expect(describedBy, "an accessible description, not only a tooltip").toBeTruthy();
    expect(document.getElementById(describedBy!)?.textContent).toBe(description);

    button.click();
    await settle();
    expect(backend.executed()).toContain("find.feed_to_listbox");
  });
});
