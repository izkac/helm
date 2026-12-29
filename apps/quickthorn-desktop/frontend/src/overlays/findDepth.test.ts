/**
 * workspace-find-redesign task 3.5 — the six everyday Search criteria as the
 * controller marshals them: Maximum depth keeps its unlimited default and
 * root-entries-only `0`; it never counts as an Advanced option (nor do
 * scope or file type, the other everyday fields); an invalid depth is
 * refused before dispatch and attributed to its Search-page field; and the
 * new Search scope / File type fields send only what the user narrowed.
 */
import { describe, expect, it } from "vitest";

import { CoreError } from "../coreError";

import {
  advancedOptionCount,
  buildFindStartArgs,
  createFindController,
  defaultFindForm,
  findFieldPage,
  validateFindForm,
  type FindFormState,
} from "./find";
import { findBackend } from "./findTestBackend";

function form(partial: Partial<FindFormState> = {}): FindFormState {
  return { ...defaultFindForm("/search"), name: "x", ...partial };
}

function args(partial: Partial<FindFormState>): Record<string, unknown> {
  const built = buildFindStartArgs(form(partial));
  if ("error" in built) throw new Error(built.error);
  return built.args;
}

describe("maximum depth", () => {
  it("is unlimited by default and sends 0 as root entries only", () => {
    expect(args({})).not.toHaveProperty("max_depth");
    expect(args({ maxDepth: "0" })).toMatchObject({ max_depth: 0 });
    expect(args({ maxDepth: " 3 " })).toMatchObject({ max_depth: 3 });
  });

  it("refuses non-integers, negatives and out-of-range depths on its own field", () => {
    for (const raw of ["-1", "1.5", "two", "4294967296"]) {
      expect(validateFindForm(form({ maxDepth: raw })), raw).toEqual({
        field: "maxDepth",
        message: `Invalid max depth: ${raw}`,
      });
      expect(buildFindStartArgs(form({ maxDepth: raw }))).toEqual({
        error: `Invalid max depth: ${raw}`,
      });
    }
    expect(validateFindForm(form({ maxDepth: "4294967295" }))).toBeNull();
  });

  it("belongs to the Search page, unlike the size bounds", () => {
    expect(findFieldPage("maxDepth")).toBe("search");
    expect(findFieldPage("root")).toBe("search");
    expect(findFieldPage("scope")).toBe("search");
    expect(findFieldPage("fileType")).toBe("search");
    expect(findFieldPage("sizeMin")).toBe("advanced");
    expect(findFieldPage("sizeMax")).toBe("advanced");
  });

  it("reports a Search-page error before an Advanced one", () => {
    expect(validateFindForm(form({ maxDepth: "-1", sizeMin: "lots" }))?.field).toBe("maxDepth");
  });
});

describe("advanced option count", () => {
  it("counts only off-page criteria — never depth, scope or file type", () => {
    expect(advancedOptionCount(form())).toBe(0);
    expect(advancedOptionCount(form({ maxDepth: "0" }))).toBe(0);
    expect(advancedOptionCount(form({ maxDepth: "7" }))).toBe(0);
    expect(
      advancedOptionCount(form({ scope: "both_panes", fileTypes: ["images"], content: "needle" })),
    ).toBe(0);
    expect(advancedOptionCount(form({ matchCase: true }))).toBe(1);
    expect(advancedOptionCount(form({ matchCase: true, maxDepth: "2" }))).toBe(1);
    expect(
      advancedOptionCount(
        form({
          matchCase: true,
          regex: true,
          wholeWords: true,
          target: "files",
          sizeMin: "1K",
          sizeMax: "2M",
          modified: "7",
          maxDepth: "1",
        }),
      ),
    ).toBe(7);
  });
});

describe("search scope and file type", () => {
  it("defaults to the current folder and any type, sending neither", () => {
    const defaults = defaultFindForm("/search");
    expect(defaults.scope).toBe("current_pane");
    expect(defaults.fileTypes).toEqual([]);
    const sent = args({});
    expect(sent).toEqual({ name: "x", root: "/search" });
  });

  it("sends a pane scope instead of a root, resolved by core at submission", () => {
    expect(args({ scope: "both_panes" })).toEqual({ name: "x", scope: "both_panes" });
    expect(args({ scope: "selected_folders" })).toEqual({ name: "x", scope: "selected_folders" });
  });

  it("sends a custom location as its root and refuses an empty one on Search in", () => {
    expect(args({ scope: "custom", root: "/elsewhere" })).toEqual({ name: "x", root: "/elsewhere" });
    expect(validateFindForm(form({ scope: "custom", root: "  " }))).toEqual({
      field: "root",
      message: "Enter a folder to search in",
    });
  });

  it("sends a chosen file type as its extension group", () => {
    expect(args({ fileTypes: ["images"] })).toMatchObject({ extension_groups: ["images"] });
  });

  it("loads the file types from core's extension-group table", async () => {
    const backend = findBackend({
      hits: [],
      groups: [
        { id: "images", label: "Images", extensions: ["png", "jpg"] },
        { id: "code", label: "Source code", extensions: ["rs", "ts"] },
      ],
    });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    await find.loadExtensionGroups();
    expect(find.snapshot().extensionGroups.map((group) => group.id)).toEqual(["images", "code"]);
    expect(backend.queries).toContain("FindExtensionGroups");
  });
});

describe("controller validation", () => {
  it("refuses an invalid depth before dispatch and names the field", async () => {
    const backend = findBackend({ hits: [] });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    find.setOpen(true);
    find.setForm({ name: "x", root: "/search", maxDepth: "-3" });
    await find.start();
    expect(backend.commands).toEqual([]);
    expect(find.snapshot().errorField).toBe("maxDepth");
    expect(find.snapshot().error).toBe("Invalid max depth: -3");
    find.setForm({ maxDepth: "0" });
    await find.start();
    expect(find.snapshot().errorField).toBeNull();
    expect(backend.executed()).toEqual(["find.start"]);
  });

  it("keeps the previous results when core refuses a Search-page criterion, naming its field", async () => {
    const backend = findBackend({ hits: [{ path: "/search/a.txt" }, { path: "/search/b.txt" }] });
    let refuse = false;
    const find = createFindController({
      query: backend.query,
      dispatch: async (command) => {
        if (refuse) {
          throw new CoreError({
            kind: { InvalidFindCriteria: { field: "scope", problem: { kind: "missing" } } },
            reason: "no folder is selected in the active pane",
          });
        }
        return backend.dispatch(command);
      },
    });
    find.setOpen(true);
    find.setForm({ name: "txt", root: "/search" });
    await find.start();
    expect(find.snapshot().hits).toHaveLength(2);

    refuse = true;
    find.setForm({ scope: "selected_folders" });
    await find.start();
    const snap = find.snapshot();
    expect(snap.error).toBe("no folder is selected in the active pane");
    expect(snap.errorField).toBe("scope");
    expect(snap.hits.map((hit) => hit.path)).toEqual(["/search/a.txt", "/search/b.txt"]);
    expect(snap.session).toBe(backend.session);
    expect(snap.loading).toBe(false);
  });
});
