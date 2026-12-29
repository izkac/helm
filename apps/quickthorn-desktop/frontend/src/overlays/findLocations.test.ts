/**
 * workspace-find-redesign task 7.7 — multi-root locations, several file
 * types, compact submitted summaries and the Show in pane scope note, as the
 * pure helpers and the controller marshal them (the rendered dialog is
 * `FindOverlay.locations.dom.test.ts`).
 *
 * Expected values are computed from the fixtures built here, never typed in
 * from a brief; every "discarded candidate" fixture differs from the winner
 * (a sibling folder that merely shares a name prefix, a duplicate with a
 * trailing slash, a nested folder) so a rule that ran but chose wrongly
 * fails.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { CoreError } from "../coreError";
import type { FindQueryInfo, RemoteRouteIdentity, WorkspaceSnapshot } from "../generated/api";

import {
  buildFindStartArgs,
  createFindController,
  defaultFindForm,
  FIND_MAX_ROOTS,
  FIND_ROOT_PATH_MAX_BYTES,
  fileTypeSummary,
  findPaneFolder,
  locationsSummary,
  refusedRootIndex,
  rootLabel,
  rootNotes,
  rootParts,
  showInPaneDescription,
  validateFindForm,
  validateRootPath,
  withRootAdded,
  withRootRemoved,
  type FindFormRoot,
  type FindFormState,
} from "./find";
import { findBackend } from "./findTestBackend";

function form(partial: Partial<FindFormState> = {}): FindFormState {
  return { ...defaultFindForm("/search"), name: "x", ...partial };
}

function root(path: string, extra: Partial<FindFormRoot> = {}): FindFormRoot {
  return { path, unavailable: false, ...extra };
}

const NAS: RemoteRouteIdentity = {
  protocol: "sftp",
  host: "nas",
  port: 22,
  username: "irena",
  root: "/",
  relative_path: "srv/photos",
};
const NAS_PATH = "/run/user/1000/gvfs/sftp:host=nas,user=irena/srv/photos";

function sent(partial: Partial<FindFormState>): Record<string, unknown> {
  const built = buildFindStartArgs(form(partial));
  if ("error" in built) throw new Error(built.error);
  return built.args;
}

describe("locations on the wire", () => {
  it("keeps pane scopes as scopes, resolved by core at submission", () => {
    expect(sent({ scope: "both_panes" })).toEqual({ name: "x", scope: "both_panes" });
    expect(sent({ scope: "selected_folders" })).toEqual({ name: "x", scope: "selected_folders" });
  });

  it("sends a custom list explicitly, in order, a remote root with its identity", () => {
    const list = [root("/c"), root("/a"), root(NAS_PATH, { remote: NAS }), root("/a/x")];
    expect(sent({ scope: "custom", root: "", roots: list })).toEqual({
      name: "x",
      scope: "custom",
      roots: [{ path: "/c" }, { path: "/a" }, { path: NAS_PATH, remote: NAS }, { path: "/a/x" }],
    });
  });

  it("sends the listed folders, never the single Search in text, for a custom list", () => {
    const args = sent({ scope: "custom", root: "", roots: [root("/only")] });
    expect(args).toEqual({ name: "x", scope: "custom", roots: [{ path: "/only" }] });
    expect(args).not.toHaveProperty("root");
  });

  it("sends every ticked file type, once each, in the order they were chosen", () => {
    expect(sent({ fileTypes: ["images", "code", "images"] })).toMatchObject({
      extension_groups: ["images", "code"],
    });
    expect(sent({ fileTypes: [] })).not.toHaveProperty("extension_groups");
  });
});

describe("validateRootPath", () => {
  it("accepts an absolute folder path and refuses the rest, naming why", () => {
    expect(validateRootPath("/a/b")).toBeNull();
    expect(validateRootPath("/C/Users/me")).toBeNull();
    expect(validateRootPath("")).toMatch(/enter a folder/i);
    expect(validateRootPath("   ")).toMatch(/enter a folder/i);
    expect(validateRootPath("docs/here")).toMatch(/must begin with \//);
    expect(validateRootPath("/a/./b")).toMatch(/`\.`|\./);
    expect(validateRootPath("/a/b/..")).toMatch(/\.\./);
    expect(validateRootPath("/a/..b")).toBeNull();
    expect(validateRootPath("/a/b\0c")).toMatch(/invalid/i);
    expect(validateRootPath(`/${"x".repeat(FIND_ROOT_PATH_MAX_BYTES)}`)).toMatch(/too long/i);
  });

  it("counts the length in UTF-8 bytes, as core does", () => {
    const wide = `/${"š".repeat(FIND_ROOT_PATH_MAX_BYTES / 2)}`;
    expect(new TextEncoder().encode(wide).length).toBeGreaterThan(FIND_ROOT_PATH_MAX_BYTES);
    expect(wide.length).toBeLessThanOrEqual(FIND_ROOT_PATH_MAX_BYTES);
    expect(validateRootPath(wide)).toMatch(/too long/i);
  });

  it("mirrors the limits declared by core", () => {
    const api = readFileSync(new URL("../../../../../crates/quickthorn-api/src/lib.rs", import.meta.url), "utf8");
    expect(api.match(/pub const FIND_MAX_ROOTS: usize = (\d+);/)?.[1]).toBe(String(FIND_MAX_ROOTS));
    expect(api.match(/pub const FIND_QUERY_TEXT_MAX_BYTES: usize = (\d+);/)?.[1]).toBe(
      String(FIND_ROOT_PATH_MAX_BYTES),
    );
    expect(api).toMatch(/FIND_ROOT_PATH_MAX_BYTES: usize = FIND_QUERY_TEXT_MAX_BYTES;/);
  });
});

describe("withRootAdded / withRootRemoved", () => {
  it("turns the typed Search in folder into the first listed folder", () => {
    const added = withRootAdded(form({ scope: "custom", root: " /typed " }), null);
    expect(added).toEqual({ scope: "custom", root: "", roots: [root("/typed")] });
  });

  it("stores a typed folder the way core reads it: doubled and trailing slashes gone", () => {
    const added = withRootAdded(form({ scope: "custom", root: " /a//b/ " }), null);
    expect("roots" in added && added.roots).toEqual([root("/a/b")]);
    // The root folder itself stays "/".
    const top = withRootAdded(form({ scope: "custom", root: "/" }), null);
    expect("roots" in top && top.roots).toEqual([root("/")]);
  });

  it("keeps the single folder already in Search in when a pane folder is added", () => {
    const added = withRootAdded(form({ scope: "custom", root: "/search" }), { path: "/other" });
    expect(added).toEqual({ scope: "custom", root: "", roots: [root("/search"), root("/other")] });
  });

  it("leaves pending text alone when a pane folder joins an existing list", () => {
    const added = withRootAdded(
      form({ scope: "custom", root: "/half", roots: [root("/a")] }),
      { path: "/b" },
    );
    expect(added).toEqual({ scope: "custom", root: "/half", roots: [root("/a"), root("/b")] });
  });

  it("carries a pane folder's remote identity and never invents one for typed text", () => {
    const remote = withRootAdded(form({ scope: "custom", root: "" }), { path: NAS_PATH, remote: NAS });
    expect("roots" in remote && remote.roots).toEqual([root(NAS_PATH, { remote: NAS })]);
    const typed = withRootAdded(form({ scope: "custom", root: NAS_PATH }), null);
    expect("roots" in typed && typed.roots).toEqual([root(NAS_PATH)]);
  });

  it("refuses an invalid path with the reason and changes nothing", () => {
    for (const bad of ["", "docs", "/a/../b", "/a/."]) {
      const added = withRootAdded(form({ scope: "custom", root: bad, roots: [root("/a")] }), null);
      expect("error" in added, bad).toBe(true);
    }
    expect(withRootAdded(form({ scope: "custom", root: "/a/../b" }), null)).toEqual({
      error: validateRootPath("/a/../b"),
    });
  });

  it("stops at the limit with a message that says the limit", () => {
    const full = Array.from({ length: FIND_MAX_ROOTS }, (_, index) => root(`/f${index}`));
    const added = withRootAdded(form({ scope: "custom", root: "", roots: full }), { path: "/one/more" });
    expect("error" in added && added.error).toContain(String(FIND_MAX_ROOTS));
    const oneShort = full.slice(0, FIND_MAX_ROOTS - 1);
    expect("roots" in withRootAdded(form({ scope: "custom", root: "", roots: oneShort }), { path: "/last" })).toBe(
      true,
    );
  });

  it("removes exactly the addressed folder", () => {
    const list = [root("/a"), root("/b"), root("/c")];
    expect(withRootRemoved(form({ scope: "custom", root: "", roots: list }), 1).roots).toEqual([
      root("/a"),
      root("/c"),
    ]);
  });
});

describe("rootNotes", () => {
  it("flags a repeated folder and a folder inside another, by whole segments", () => {
    const notes = rootNotes([
      root("/a"),
      root("/b"),
      root("/a/"), // the same folder as /a, with a trailing slash
      root("/a/x"), // inside /a
      root("/ab"), // shares a name prefix with /a, is NOT inside it
    ]);
    expect(notes[0]).toBeNull();
    expect(notes[1]).toBeNull();
    expect(notes[2]).toMatch(/already listed/i);
    expect(notes[3]).toMatch(/inside \/a\b/);
    expect(notes[4]).toBeNull();
  });

  it("names the folder that contains an earlier, deeper one too", () => {
    const notes = rootNotes([root("/a/x"), root("/a")]);
    expect(notes[0]).toMatch(/inside \/a\b/);
    expect(notes[1]).toBeNull();
  });
});

describe("validation of the list", () => {
  it("attributes a bad listed folder to its row on the Search in field", () => {
    const bad = form({ scope: "custom", root: "", roots: [root("/ok"), root("/a/../b"), root("/fine")] });
    expect(validateFindForm(bad)).toEqual({
      field: "root",
      message: validateRootPath("/a/../b"),
      rootIndex: 1,
    });
    expect(buildFindStartArgs(bad)).toEqual({ error: validateRootPath("/a/../b") });
  });

  it("refuses text left in Search in beside a list rather than ignoring it", () => {
    const pending = validateFindForm(form({ scope: "custom", root: "/half", roots: [root("/a")] }));
    expect(pending?.field).toBe("root");
    expect(pending?.message).toContain("/half");
    expect(pending?.message).toMatch(/add/i);
    expect(pending).not.toHaveProperty("rootIndex");
  });

  it("refuses more folders than core takes", () => {
    const many = Array.from({ length: FIND_MAX_ROOTS + 1 }, (_, index) => root(`/f${index}`));
    const refused = validateFindForm(form({ scope: "custom", root: "", roots: many }));
    expect(refused?.field).toBe("root");
    expect(refused?.message).toContain(String(FIND_MAX_ROOTS));
  });

  it("does not check the legacy single Search in folder here (core's own refusal stays)", () => {
    expect(validateFindForm(form({ scope: "custom", root: "relative" }))).toBeNull();
  });
});

describe("refusedRootIndex", () => {
  const refusal = (field: string) =>
    new CoreError({
      kind: { InvalidFindCriteria: { field, problem: { kind: "invalid_value" } } },
      reason: "no",
    });

  it("reads the row out of core's roots[i] field names", () => {
    expect(refusedRootIndex(refusal("roots[2].path"))).toBe(2);
    expect(refusedRootIndex(refusal("roots[0].remote"))).toBe(0);
    expect(refusedRootIndex(refusal("roots[15].path"))).toBe(15);
  });

  it("is null for anything that is not one row's problem", () => {
    expect(refusedRootIndex(refusal("roots"))).toBeNull();
    expect(refusedRootIndex(refusal("root"))).toBeNull();
    expect(refusedRootIndex(refusal("name"))).toBeNull();
    expect(refusedRootIndex(new Error("boom"))).toBeNull();
    expect(refusedRootIndex(null)).toBeNull();
  });
});

describe("rootLabel", () => {
  it("is the path for a local folder and the readable location for a remote one", () => {
    expect(rootLabel({ path: "/a/b" })).toBe("/a/b");
    expect(rootLabel({ path: NAS_PATH, remote: NAS })).toBe("SFTP · irena@nas · photos");
  });
});

describe("rootParts", () => {
  it("splits a folder into its own name and where it lives", () => {
    expect(rootParts("/a/b")).toEqual({ name: "b", parent: "/a" });
    expect(rootParts("/a/b/")).toEqual({ name: "b", parent: "/a" });
    expect(rootParts("/a")).toEqual({ name: "a", parent: "/" });
    expect(rootParts("/")).toEqual({ name: "/", parent: "" });
    expect(rootParts("/C/Users/me/docs")).toEqual({ name: "docs", parent: "/C/Users/me" });
  });
});

describe("file type summary", () => {
  const groups = [
    { id: "images", label: "Images", extensions: ["png"] },
    { id: "documents", label: "Documents", extensions: ["pdf"] },
    { id: "code", label: "Source code", extensions: ["rs"] },
  ];

  it("says Any type, one label, or the labels in chosen order", () => {
    expect(fileTypeSummary([], groups)).toBe("Any type");
    expect(fileTypeSummary(["code"], groups)).toBe("Source code");
    expect(fileTypeSummary(["documents", "images"], groups)).toBe("Documents, Images");
  });

  it("counts three or more, and shows an id core no longer offers as itself", () => {
    expect(fileTypeSummary(["images", "documents", "code"], groups)).toBe("3 types");
    expect(fileTypeSummary(["retired"], groups)).toBe("retired");
  });
});

describe("submitted locations, compactly", () => {
  function submitted(scope: string, paths: string[], remote: Record<string, RemoteRouteIdentity> = {}) {
    return {
      name: { text: "x", truncated: false },
      root: { text: paths[0] ?? "", truncated: false },
      roots: paths.map((path) => ({
        path: { text: path, truncated: false },
        ...(remote[path] != null ? { remote: remote[path] } : {}),
      })),
      scope,
    } as unknown as FindQueryInfo;
  }

  it("names a single folder", () => {
    expect(locationsSummary(submitted("custom", ["/search"]))).toEqual({
      text: "/search",
      title: "/search",
      count: 1,
    });
    expect(locationsSummary(submitted("custom", [NAS_PATH], { [NAS_PATH]: NAS })).text).toBe(
      "SFTP · irena@nas · photos",
    );
  });

  it("counts the folders of a custom search and lists their real paths on demand", () => {
    const paths = ["/a", "/b", "/c"];
    const summary = locationsSummary(submitted("custom", paths));
    expect(summary.text).toBe(`${paths.length} folders`);
    expect(summary.title).toBe(paths.join("\n"));
    expect(summary.count).toBe(paths.length);
  });

  it("names the pane and selection scopes instead of counting them", () => {
    expect(locationsSummary(submitted("both_panes", ["/left", "/right"])).text).toBe("Both pane folders");
    expect(locationsSummary(submitted("selected_folders", ["/s/one", "/s/two"])).text).toBe("2 selected folders");
    expect(locationsSummary(submitted("selected_folders", ["/s/one"])).text).toBe("1 selected folder");
    expect(locationsSummary(submitted("both_panes", ["/left", "/right"])).title).toBe("/left\n/right");
  });
});

describe("findPaneFolder", () => {
  const workspace = {
    left: {
      active_tab: 2,
      tabs: [
        { tab: 1, path: "/not-active", route: { kind: "file", path: "/not-active" } },
        { tab: 2, path: "/left/here", route: { kind: "file", path: "/left/here" } },
      ],
    },
    right: {
      active_tab: 9,
      tabs: [{ tab: 9, path: NAS_PATH, route: { kind: "file", path: NAS_PATH, remote: NAS } }],
    },
  } as unknown as WorkspaceSnapshot;

  it("reads the active tab's folder, with the remote identity its route carries", () => {
    expect(findPaneFolder(workspace, "left")).toEqual({ path: "/left/here" });
    expect(findPaneFolder(workspace, "right")).toEqual({ path: NAS_PATH, remote: NAS });
  });

  it("has no folder for a pane that shows a catalogue or an unavailable place", () => {
    const other = {
      left: {
        active_tab: 1,
        tabs: [{ tab: 1, path: "/gone", route: { kind: "unavailable", path: "/gone", cause: {} } }],
      },
      right: { active_tab: 1, tabs: [{ tab: 1, route: { kind: "network", view: "hosts" } }] },
    } as unknown as WorkspaceSnapshot;
    expect(findPaneFolder(other, "left")).toBeNull();
    expect(findPaneFolder(other, "right")).toBeNull();
  });
});

describe("Show in pane", () => {
  it("says it shows every collected match, not only the rows listed", () => {
    const text = showInPaneDescription(137);
    expect(text).toContain("137");
    expect(text).toMatch(/all 137 collected matches/i);
    expect(text).toMatch(/not only/i);
    // It must not promise controls the fed pane does not have (no filter),
    // and names what it does offer since UX-10.
    expect(text).not.toMatch(/filter/i);
    expect(text).toMatch(/sort and mark/i);
  });

  it("is singular for one match and honest about none", () => {
    expect(showInPaneDescription(1)).toMatch(/the 1 collected match\b/i);
    expect(showInPaneDescription(0)).toMatch(/no collected matches/i);
  });

  it("is documented for users, in the Find section of the user guide", () => {
    const guide = readFileSync(new URL("../../../../../docs/user-guide.md", import.meta.url), "utf8");
    const section = guide.slice(guide.indexOf("## Find, view, and rename"));
    expect(section).toMatch(/\*\*Show in pane\*\*/);
    const paragraph = section.slice(section.indexOf("**Show in pane**"), section.indexOf("**F3**"));
    expect(paragraph).toMatch(/every match|all collected matches/i);
    expect(paragraph).toMatch(/not only/i);
  });
});

describe("controller: the custom list", () => {
  async function opened(options: Parameters<typeof findBackend>[0] = { hits: [] }) {
    const backend = findBackend(options);
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    find.setOpen(true);
    find.setForm({ name: "x", scope: "custom", root: "" });
    return { backend, find };
  }

  it("adds and removes folders in the draft and marks the draft changed after a search", async () => {
    const { backend, find } = await opened({ hits: [{ path: "/a/f.txt" }], roots: ["/a"] });
    expect(find.addRoot({ path: "/a" })).toBe(true);
    await find.start();
    expect(backend.starts()).toEqual([{ name: "x", scope: "custom", roots: [{ path: "/a" }] }]);
    expect(find.snapshot().draftChanged).toBe(false);

    expect(find.addRoot({ path: "/b" })).toBe(true);
    expect(find.snapshot().form.roots.map((entry) => entry.path)).toEqual(["/a", "/b"]);
    expect(find.snapshot().draftChanged, "the submitted label stays, the draft differs").toBe(true);
    expect(find.snapshot().query?.roots?.map((entry) => entry.path.text)).toEqual(["/a"]);

    find.removeRoot(1);
    expect(find.snapshot().form.roots.map((entry) => entry.path)).toEqual(["/a"]);
    expect(find.snapshot().draftChanged).toBe(false);
  });

  it("reports a refused add on the Search in field and leaves the list as it was", async () => {
    const { find } = await opened();
    find.addRoot({ path: "/a" });
    find.setForm({ root: "/x/../y" });
    expect(find.addRoot(null)).toBe(false);
    const snap = find.snapshot();
    expect(snap.errorField).toBe("root");
    expect(snap.errorRoot).toBeNull();
    expect(snap.error).toBe(validateRootPath("/x/../y"));
    expect(snap.form.roots.map((entry) => entry.path)).toEqual(["/a"]);
    expect(snap.form.root).toBe("/x/../y");

    find.setForm({ root: "/y" });
    expect(find.addRoot(null)).toBe(true);
    expect(find.snapshot().errorField, "a good add clears the refusal").toBeNull();
  });

  it("maps core's refusal of roots[i] onto row i and keeps the results", async () => {
    const { backend, find } = await opened({
      hits: [{ path: "/a/f.txt" }],
      refuse: (args) => {
        const roots = (args.roots ?? []) as { path: string }[];
        return roots.length > 2
          ? new CoreError({
              kind: { InvalidFindCriteria: { field: "roots[2].path", problem: { kind: "invalid_value" } } },
              reason: "this folder does not exist",
            })
          : null;
      },
    });
    find.addRoot({ path: "/a" });
    find.addRoot({ path: "/b" });
    await find.start();
    const before = find.snapshot();
    expect(before.session).not.toBeNull();

    find.addRoot({ path: "/nope" });
    await find.start();
    expect(backend.starts()).toHaveLength(2);
    const after = find.snapshot();
    expect(after.errorField).toBe("root");
    expect(after.errorRoot).toBe(2);
    expect(after.error).toContain("does not exist");
    expect(after.session, "the results on screen stay").toBe(before.session);
    expect(after.total).toBe(before.total);

    find.removeRoot(2);
    expect(find.snapshot().errorField, "editing the list drops the row's refusal").toBeNull();
    expect(find.snapshot().errorRoot).toBeNull();
  });

  it("refuses a search on a bad listed folder before dispatching, on that row", async () => {
    const { backend, find } = await opened();
    find.setForm({ roots: [root("/ok"), root("relative")] });
    await find.start();
    expect(backend.starts()).toEqual([]);
    const snap = find.snapshot();
    expect(snap.errorField).toBe("root");
    expect(snap.errorRoot).toBe(1);
  });
});

describe("production wiring", () => {
  it("the shell hands the dialog both panes' folders, read from their active tabs' routes", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    const start = main.indexOf("<FindOverlay");
    const mount = main.slice(start, main.indexOf("/>", start));
    expect(mount).toMatch(/panes=\{/);
    expect(mount).toMatch(/const side = resolveActiveSide\(\)/);
    expect(mount).toMatch(/active: findPaneFolder\(ws, side\)/);
    expect(mount).toMatch(/other: findPaneFolder\(ws, side === "left" \? "right" : "left"\)/);
  });
});
