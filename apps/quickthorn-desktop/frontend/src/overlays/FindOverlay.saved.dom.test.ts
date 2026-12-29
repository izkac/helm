/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 7.3 — the Saved searches page, rendered for
 * real (jsdom) over the real controller and a fake core store.
 *
 * - Load fills the draft and returns to Search; it never starts a search and
 *   never replaces the results or the submitted label on screen.
 * - A remote root whose connection is unavailable is shown as such in the
 *   draft, and nothing starts until Search is pressed.
 * - Save reports success only after core confirmed the write; a duplicate
 *   name is refused with an explicit Overwrite, a failed write keeps the
 *   typed name and the draft, and the store is exactly as it was.
 * - Rename and Delete report what happened; Delete never touches a running
 *   search.
 * - Recent searches appear only while recording is on (off by default, with
 *   an explicit way to turn it on); they load like a saved search and can be
 *   cleared or turned off.
 * - Reset criteria returns the draft to the defaults without touching the
 *   results.
 */
import { afterEach, describe, expect, it } from "vitest";

import type { FindCriteriaDraft } from "../generated/api";

import { buildFindStartArgs, defaultFindForm } from "./find";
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
import { apiError, draftFromArgs } from "./findTestBackend";

afterEach(() => unmountAll());

const HITS = [{ path: "/search/a.txt" }, { path: "/search/sub/b.txt" }];

/** A saved search that differs from the plain `txt` search in every field the
 *  Search page shows, over two custom folders. */
const ALPHA: FindCriteriaDraft = draftFromArgs({
  name: "*.md",
  name_mode: "wildcard",
  content: "alpha",
  content_mode: "not_contains",
  scope: "custom",
  roots: [{ path: "/docs" }, { path: "/logs" }],
  max_depth: 3,
  exclude_folders: ["deep"],
});

/** A pane-relative saved search: "the current folder on load". */
const HERE: FindCriteriaDraft = draftFromArgs({ name: "*.rs", scope: "current_pane" });

const NAS_ROOT = {
  path: "sftp://nas/share",
  remote: {
    protocol: "sftp" as const,
    host: "nas",
    port: 22,
    root: "/",
    relative_path: "share",
    username: "me",
  },
};
const REMOTE: FindCriteriaDraft = draftFromArgs({
  name: "*.psd",
  scope: "custom",
  roots: [NAS_ROOT],
});

/** Every criterion the dialog can hold, so a lossy load shows up as a diff. */
const RICH: FindCriteriaDraft = draftFromArgs({
  name: "^rep.*\\.md$",
  name_mode: "regex",
  name_target: "relative_path",
  name_match_case: true,
  content: "Total",
  content_mode: "regex",
  content_match_case: false,
  content_whole_word: true,
  scope: "custom",
  roots: [{ path: "/a" }, { path: "/b" }],
  target: "files",
  size_min: 500 * 1024,
  size_max: 3 * 1024 ** 3,
  modified: { kind: "range", from: "2026-01-01", to: "2026-03-31", timezone: "Europe/Ljubljana" },
  hidden: "exclude",
  exclude_files: ["*.bak", "~*"],
  exclude_folders: [".git", "node_modules"],
  extension_groups: ["documents"],
  max_depth: 0,
});

async function openSaved(): Promise<void> {
  byTestId("find-tab-saved").click();
  await settle();
}

async function searched(options: Parameters<typeof mountFind>[0]) {
  const mounted = mountFind({ activePanePath: "/search", ...options });
  await settle();
  await typeInto("find-name-input", "txt");
  await clickTestId("find-start");
  return mounted;
}

function row(name: string): HTMLElement {
  const found = [...document.querySelectorAll<HTMLElement>('[data-testid="find-saved-row"]')].filter(
    (candidate) => candidate.dataset.name === name,
  );
  expect(found.length, `exactly one saved row named ${name}`).toBe(1);
  return found[0]!;
}

function rowNames(): string[] {
  return [...document.querySelectorAll<HTMLElement>('[data-testid="find-saved-row"]')].map(
    (candidate) => candidate.dataset.name ?? "",
  );
}

async function press(scope: HTMLElement, testId: string): Promise<void> {
  const button = scope.querySelector<HTMLElement>(`[data-testid="${testId}"]`);
  expect(button, `${testId} inside its row`).not.toBeNull();
  button!.click();
  await settle();
}

function feedback(): HTMLElement {
  return byTestId("find-saved-feedback");
}

function resultRows(): number {
  return byTestId("find-results").querySelectorAll('[role="option"]').length;
}

function input(id: string): HTMLInputElement {
  return byTestId<HTMLInputElement>(id);
}

describe("Saved searches page — listing", () => {
  it("lists every saved search with its name and a compact summary", async () => {
    mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [
        { name: "Alpha", criteria: ALPHA },
        { name: "Here", criteria: HERE },
      ],
    });
    await settle();
    await openSaved();

    expect(rowNames()).toEqual(["Alpha", "Here"]);
    const summary = row("Alpha").textContent ?? "";
    expect(summary).toContain(ALPHA.name);
    expect(summary).toContain(ALPHA.content ?? "");
    expect(summary).toContain(`Depth ${ALPHA.max_depth}`);
    expect(summary).toContain(ALPHA.roots![0]!.path);
    // The pane-relative search says so instead of naming a folder.
    expect(row("Here").textContent).toContain("Current folder");
    expect(maybeTestId("find-saved-empty")).toBeNull();
  });

  it("says so when nothing is saved, and offers to save", async () => {
    mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await openSaved();

    expect(rowNames()).toEqual([]);
    expect(byTestId("find-saved-empty").textContent).toMatch(/no saved searches/i);
    expect(byTestId("find-saved-save")).toBeTruthy();
  });

  it("lists and summarizes any number of saved searches from one query", async () => {
    const many = Array.from({ length: 30 }, (_, index) => ({
      name: `Search ${index}`,
      criteria: draftFromArgs({ name: `*.ext${index}` }),
    }));
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search", saved: many });
    await settle();
    backend.queries.length = 0;

    await openSaved();

    const asked = backend.queries;
    expect(asked.filter((q) => q === "SavedSearches")).toHaveLength(1);
    expect(
      asked.filter((q) => typeof q === "object" && "SavedSearch" in q),
      "no per-entry query: each would re-read and re-validate the whole file",
    ).toEqual([]);
    expect(rowNames()).toEqual(many.map((entry) => entry.name));
    expect(row("Search 7").textContent).toContain("*.ext7");

    // A write re-lists with one query too.
    backend.queries.length = 0;
    await typeInto("find-saved-name", "One more");
    await clickTestId("find-saved-save");
    expect(backend.queries.filter((q) => q === "SavedSearches")).toHaveLength(1);
    expect(backend.queries.filter((q) => typeof q === "object" && "SavedSearch" in q)).toEqual([]);
    expect(rowNames()).toHaveLength(many.length + 1);
  });

  it("tells the user when the shell could not attach the store, not only the console", async () => {
    mountFind({
      hits: HITS,
      activePanePath: "/search",
      storeError: "cannot resolve the platform data directory",
    });
    await settle();
    await openSaved();

    const problem = byTestId("find-saved-store-error");
    expect(problem.textContent).toContain("cannot resolve the platform data directory");
    expect(problem.textContent).toMatch(/QUICKTHORN_SAVED_SEARCHES_FILE/);
    expect(problem.getAttribute("role")).toBe("alert");
  });

  it("shows no store problem when the store attached", async () => {
    mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await openSaved();
    expect(maybeTestId("find-saved-store-error")).toBeNull();
  });

  it("reports an unreadable store instead of an empty list", async () => {
    mountFind({
      hits: HITS,
      activePanePath: "/search",
      savedReadFailure: apiError(
        { SavedSearchUnsupportedVersion: { found: 2, supported: 1 } },
        "saved-searches file declares version 2; this build reads version 1",
        "update Quickthorn; the file is left unchanged",
      ),
    });
    await settle();
    await openSaved();

    const problem = byTestId("find-saved-list-error");
    expect(problem.textContent).toContain("version 2");
    expect(problem.textContent).toContain("update Quickthorn");
    expect(maybeTestId("find-saved-empty"), "an unreadable store is not an empty one").toBeNull();
  });
});

it("saves from Search and duplicates saved criteria without replacing the active draft or hits", async () => {
  const criteria = { ...HERE, max_depth: 1, index: "require" as const };
  const { backend } = await searched({ hits: HITS, saved: [{ name: "Rust", criteria }] });
  await clickTestId("find-save-shortcut");
  expect(document.activeElement).toBe(input("find-saved-name"));
  expect(row("Rust").textContent).toContain("Index only");
  await press(row("Rust"), "find-saved-duplicate");
  expect(input("find-saved-name").value).toBe("Rust copy");
  await typeInto("find-saved-name", "   ");
  const before = backend.executed().length;
  await clickTestId("find-saved-save");
  expect(backend.executed()).toHaveLength(before);
  expect(byTestId("find-saved-feedback").textContent).toContain("Enter a name");
  await typeInto("find-saved-name", "Rust copy");
  await clickTestId("find-saved-save");
  expect(backend.savedNow().find(entry => entry.name === "Rust copy")?.criteria).toEqual(criteria);
  expect(input("find-name-input").value).toBe("txt");
  expect(resultRows()).toBe(2);
  expect(backend.starts()).toHaveLength(1);
});

it("keeps the depth meaning visible while selecting a method", async () => {
  mountFind({ hits: HITS, activePanePath: "/search" });
  await settle();
  await typeInto("find-max-depth", "0");
  expect(byTestId("find-depth-hint").textContent).toMatch(/only/i);
  await typeInto("find-max-depth", "1");
  expect(byTestId("find-depth-hint").textContent).toContain("1 level");
});

describe("Saved searches page — Load", () => {
  it("fills the draft and goes to Search without starting or replacing anything", async () => {
    const { backend, controller } = await searched({
      hits: HITS,
      saved: [{ name: "Alpha", criteria: ALPHA }],
    });
    const before = controller.snapshot();
    expect(backend.starts()).toHaveLength(1);
    expect(resultRows()).toBe(HITS.length);
    await openSaved();

    await press(row("Alpha"), "find-saved-load");

    // The draft is the saved criteria — read back from the controls.
    expect(input("find-name-input").value).toBe(ALPHA.name);
    expect(input("find-content-input").value).toBe(ALPHA.content);
    expect(input("find-max-depth").value).toBe(String(ALPHA.max_depth));
    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe(ALPHA.scope);
    const roots = [...byTestId("find-loaded-roots").querySelectorAll("li")].map((item) =>
      item.getAttribute("data-path"),
    );
    expect(roots).toEqual(ALPHA.roots!.map((root) => root.path));
    // Back on Search, name field focused, and the notice says nothing ran.
    expect(shown(byTestId("find-form"))).toBe(true);
    expect(document.activeElement).toBe(byTestId("find-name-input"));
    expect(byTestId("find-draft-notice").textContent).toContain("Alpha");
    expect(byTestId("find-draft-notice").textContent).toMatch(/nothing has (run|started)/i);

    // Nothing started, nothing replaced, nothing stopped.
    expect(backend.starts()).toHaveLength(1);
    expect(backend.executed().filter((id) => id === "find.stop" || id === "find.cancel")).toEqual([]);
    const after = controller.snapshot();
    expect(after.session).toBe(before.session);
    expect(after.total).toBe(before.total);
    expect(after.outcome).toBe(before.outcome);
    expect(after.query).toEqual(before.query);
    expect(resultRows()).toBe(HITS.length);
    expect(byTestId("find-submitted-summary").textContent).toContain("txt");
    // ... and the results now say the draft no longer matches them.
    expect(byTestId("find-draft-changed")).toBeTruthy();
  });

  it("runs the loaded criteria only when Search is pressed, and drops the notice", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [{ name: "Alpha", criteria: ALPHA }],
    });
    await settle();
    await openSaved();
    await press(row("Alpha"), "find-saved-load");
    expect(backend.starts()).toEqual([]);

    await clickTestId("find-start");

    expect(backend.starts()).toEqual([
      {
        name: ALPHA.name,
        name_mode: "wildcard",
        content: ALPHA.content,
        content_mode: "not_contains",
        scope: "custom",
        roots: ALPHA.roots,
        max_depth: ALPHA.max_depth,
        exclude_folders: ALPHA.exclude_folders,
      },
    ]);
    expect(maybeTestId("find-draft-notice")).toBeNull();
  });

  it("shows a remote root as it was saved, marks it unavailable, and starts nothing", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [{ name: "Studio", criteria: REMOTE }],
      unavailableRoots: [NAS_ROOT.path],
    });
    await settle();
    await openSaved();

    await press(row("Studio"), "find-saved-load");

    const item = byTestId("find-loaded-roots").querySelector("li")!;
    expect(item.getAttribute("data-path")).toBe(NAS_ROOT.path);
    expect(item.getAttribute("data-state")).toBe("unavailable");
    expect(item.textContent).toMatch(/unavailable/i);
    expect(byTestId("find-draft-notice").textContent).toMatch(/unavailable/i);
    expect(backend.starts()).toEqual([]);

    // Submitting sends the saved identity verbatim — never an invented URI.
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);
    expect(backend.starts()[0]!.roots).toEqual([NAS_ROOT]);
  });

  it("puts a pane-relative search on the folder the dialog was opened for", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/elsewhere",
      saved: [{ name: "Here", criteria: HERE }],
    });
    await settle();
    await typeInto("find-root-input", "/custom");
    await openSaved();

    await press(row("Here"), "find-saved-load");

    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe("current_pane");
    expect(input("find-root-input").value).toBe("/elsewhere");
    await clickTestId("find-start");
    expect(backend.starts()[0]!.root).toBe("/elsewhere");
  });

  it("loads a search with several file types, ticked in the File type field (task 7.7)", async () => {
    const several = draftFromArgs({ name: "x", extension_groups: ["documents", "images"] });
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      groups: [
        { id: "images", label: "Images", extensions: ["png"] },
        { id: "documents", label: "Documents", extensions: ["pdf"] },
        { id: "code", label: "Source code", extensions: ["rs"] },
      ],
      saved: [{ name: "Many types", criteria: several }],
    });
    await settle();
    await openSaved();

    await press(row("Many types"), "find-saved-load");

    expect(maybeTestId("find-saved-feedback"), "nothing was refused").toBeNull();
    expect(input("find-name-input").value).toBe("x");
    expect(byTestId("find-file-type").textContent?.trim()).toBe("Documents, Images");
    byTestId("find-file-type").click();
    await settle();
    const ticked = [
      ...byTestId("find-file-type-options").querySelectorAll<HTMLInputElement>('input[type="checkbox"]'),
    ]
      .filter((box) => box.checked)
      .map((box) => box.value);
    expect(ticked).toEqual(["images", "documents"]);
    expect(backend.starts(), "loading never starts a search").toEqual([]);
    await clickTestId("find-start");
    expect(backend.starts()[0]!.extension_groups).toEqual(["documents", "images"]);
  });

  it("reports a saved search that vanished and keeps the draft", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [{ name: "Alpha", criteria: ALPHA }],
    });
    await settle();
    await typeInto("find-name-input", "keep me");
    await openSaved();
    // Deleted behind the dialog's back (another window, a hand edit): the
    // list on screen is older than the store.
    backend.setSavedReadFailure(
      apiError(
        "UnknownSavedSearch",
        "no saved search named Alpha",
        "re-read Query::SavedSearches for the current names",
      ),
    );

    await press(row("Alpha"), "find-saved-load");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toMatch(/no longer|deleted|renamed/i);
    expect(feedback().textContent, "no API names in user-facing text").not.toMatch(/Query::|find./);
    expect(input("find-name-input").value).toBe("keep me");
  });
});

describe("Saved searches page — Save", () => {
  it("saves the draft under a name and reports it only after core confirmed the write", async () => {
    const { backend } = await searched({ hits: HITS });
    await typeInto("find-content-input", "needle");
    await openSaved();
    await typeInto("find-saved-name", "  Needle search ");
    const release = backend.holdSavedWrites();

    byTestId("find-saved-save").click();
    await settle();

    // Core has not answered: nothing is claimed, nothing is stored.
    expect(feedback().textContent).not.toMatch(/saved “/i);
    expect(backend.savedNow()).toEqual([]);
    release();
    await settle();

    const sent = backend.commands
      .map((command) => (command as { Execute?: { id: string; args?: Record<string, unknown> } }).Execute)
      .filter((call) => call?.id === "find.saved.save");
    const draft = { ...defaultFindForm("/search"), name: "txt", content: "needle" };
    const built = buildFindStartArgs(draft);
    expect("args" in built).toBe(true);
    expect(sent).toHaveLength(1);
    expect(sent[0]!.args!.name).toBe("Needle search");
    expect(sent[0]!.args!.overwrite).toBeUndefined();
    // The current folder is saved as "the current folder on load", not as
    // the folder that happened to be active.
    expect(sent[0]!.args!.criteria).toEqual({
      ...("args" in built ? built.args : {}),
      root: undefined,
      scope: "current_pane",
    });
    expect(backend.savedNow().map((entry) => entry.name)).toEqual(["Needle search"]);
    expect(feedback().dataset.tone).toBe("success");
    expect(feedback().textContent).toContain("Needle search");
    expect(rowNames()).toEqual(["Needle search"]);
    // The results are exactly as they were.
    expect(backend.starts()).toHaveLength(1);
    expect(resultRows()).toBe(HITS.length);
  });

  it("refuses a duplicate name, then replaces it only on an explicit Overwrite", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [{ name: "Alpha", criteria: ALPHA }],
    });
    await settle();
    await typeInto("find-name-input", "beta-pattern");
    await openSaved();
    await typeInto("find-saved-name", "alpha");

    await clickTestId("find-saved-save");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toMatch(/already exists/i);
    expect(backend.savedNow()).toEqual([{ name: "Alpha", criteria: ALPHA }]);
    expect(input("find-saved-name").value).toBe("alpha");

    await clickTestId("find-saved-overwrite");

    const [stored] = backend.savedNow();
    expect(stored!.criteria.name).toBe("beta-pattern");
    expect(backend.savedNow()).toHaveLength(1);
    expect(feedback().dataset.tone).toBe("success");
    expect(feedback().textContent).toMatch(/replaced/i);
    expect(maybeTestId("find-saved-overwrite")).toBeNull();
  });

  it("keeps the name, the draft and the store when the write fails, with an actionable message", async () => {
    const { backend } = await searched({
      hits: HITS,
      saved: [{ name: "Alpha", criteria: ALPHA }],
    });
    await openSaved();
    await typeInto("find-saved-name", "Another");
    backend.setSavedFailure(
      apiError(
        "SavedSearchIo",
        "saved-searches store I/O error: access is denied",
        "check the saved-searches file path and permissions, then retry",
      ),
    );

    await clickTestId("find-saved-save");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toContain("access is denied");
    expect(feedback().textContent).toContain("then retry");
    expect(feedback().textContent).not.toMatch(/^saved/i);
    expect(backend.savedNow()).toEqual([{ name: "Alpha", criteria: ALPHA }]);
    expect(input("find-saved-name").value).toBe("Another");
    expect(input("find-name-input").value).toBe("txt");
    expect(resultRows()).toBe(HITS.length);

    // Retry after the cause is fixed: the same click now saves.
    backend.setSavedFailure(null);
    await clickTestId("find-saved-save");
    expect(backend.savedNow().map((entry) => entry.name)).toEqual(["Alpha", "Another"]);
    expect(feedback().dataset.tone).toBe("success");
  });

  it("says an invalid criterion in the user's terms, never with core's find.start action (F38)", async () => {
    // What core refuses a save with when its own validation of the stored
    // criteria fails (a name regex that does not compile; a text over the
    // byte limit). Core's action for both names the `find.start` command.
    const refusals = [
      {
        error: apiError(
          { InvalidFindCriteria: { field: "name", problem: { kind: "invalid_regex" } } },
          "name pattern is not a valid regular expression",
          "fix the name regex and retry find.start",
        ),
        said: "Not a valid regular expression",
      },
      {
        error: apiError(
          { InvalidFindCriteria: { field: "content", problem: { kind: "too_long", max: 4096 } } },
          "content text is longer than 4096 bytes",
          "fix this criterion and retry find.start",
        ),
        said: "content text is longer than 4096 bytes",
      },
    ];
    for (const { error, said } of refusals) {
      const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
      await settle();
      await openSaved();
      await typeInto("find-saved-name", "Bad");
      backend.setSavedFailure(error);

      await clickTestId("find-saved-save");

      expect(feedback().dataset.tone).toBe("error");
      expect(feedback().textContent).toContain(said);
      expect(feedback().textContent).not.toMatch(/find\.start|retry find/i);
      expect(backend.savedNow()).toEqual([]);
      unmountAll();
    }
  });

  it("names a bad name without sending anything", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await openSaved();

    await clickTestId("find-saved-save");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toMatch(/name/i);
    expect(backend.executed()).not.toContain("find.saved.save");
  });

  it("refuses a malformed draft before writing anything, naming the field", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await typeInto("find-size-min", "abc");
    await openSaved();
    await typeInto("find-saved-name", "Broken");

    await clickTestId("find-saved-save");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toContain("Invalid minimum size: abc");
    expect(backend.executed()).not.toContain("find.saved.save");
    expect(backend.savedNow()).toEqual([]);
  });

  it("round-trips every criterion: load then save under a new name stores the same criteria", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      saved: [{ name: "Rich", criteria: RICH }],
    });
    await settle();
    await openSaved();
    await press(row("Rich"), "find-saved-load");
    await openSaved();
    await typeInto("find-saved-name", "Rich copy");

    await clickTestId("find-saved-save");

    expect(feedback().dataset.tone).toBe("success");
    const [original, copy] = backend.savedNow();
    expect(original!.criteria).toEqual(RICH);
    expect(copy!.criteria).toEqual(RICH);
    expect(backend.starts()).toEqual([]);
  });
});

describe("Saved searches page — Rename and Delete", () => {
  const SEEDED = [
    { name: "Alpha", criteria: ALPHA },
    { name: "Here", criteria: HERE },
  ];

  it("renames a saved search and reports it", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search", saved: SEEDED });
    await settle();
    await openSaved();

    await press(row("Alpha"), "find-saved-rename");
    const editor = row("Alpha").querySelector<HTMLInputElement>('[data-testid="find-saved-rename-input"]')!;
    expect(editor.value).toBe("Alpha");
    editor.value = "Beta";
    editor.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    await press(row("Alpha"), "find-saved-rename-confirm");

    expect(backend.savedNow().map((entry) => entry.name)).toEqual(["Beta", "Here"]);
    expect(rowNames()).toEqual(["Beta", "Here"]);
    expect(feedback().dataset.tone).toBe("success");
    expect(feedback().textContent).toContain("Beta");
    const renames = backend.commands.filter(
      (command) => (command as { Execute?: { id: string } }).Execute?.id === "find.saved.rename",
    );
    expect(renames).toEqual([
      { Execute: { id: "find.saved.rename", args: { name: "Alpha", new_name: "Beta" } } },
    ]);
  });

  it("refuses a rename onto another saved name and leaves both as they were", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search", saved: SEEDED });
    await settle();
    await openSaved();

    await press(row("Alpha"), "find-saved-rename");
    const editor = row("Alpha").querySelector<HTMLInputElement>('[data-testid="find-saved-rename-input"]')!;
    editor.value = "HERE";
    editor.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    await press(row("Alpha"), "find-saved-rename-confirm");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toMatch(/already exists/i);
    expect(backend.savedNow().map((entry) => entry.name)).toEqual(["Alpha", "Here"]);
    expect(rowNames()).toEqual(["Alpha", "Here"]);
  });

  it("asks before deleting, and Keep changes nothing", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search", saved: SEEDED });
    await settle();
    await openSaved();

    await press(row("Alpha"), "find-saved-delete");
    expect(backend.executed()).not.toContain("find.saved.delete");
    await press(row("Alpha"), "find-saved-delete-cancel");

    expect(backend.executed()).not.toContain("find.saved.delete");
    expect(rowNames()).toEqual(["Alpha", "Here"]);
    expect(row("Alpha").querySelector('[data-testid="find-saved-delete-confirm"]')).toBeNull();
  });

  it("deletes after confirmation and never touches the running search", async () => {
    const { backend, controller } = await searched({ hits: HITS, complete: false, saved: SEEDED });
    const running = controller.snapshot();
    expect(running.polling || running.loading || !running.complete).toBe(true);
    await openSaved();

    await press(row("Alpha"), "find-saved-delete");
    await press(row("Alpha"), "find-saved-delete-confirm");

    expect(backend.savedNow().map((entry) => entry.name)).toEqual(["Here"]);
    expect(rowNames()).toEqual(["Here"]);
    expect(feedback().dataset.tone).toBe("success");
    expect(feedback().textContent).toContain("Alpha");
    expect(backend.executed().filter((id) => id === "find.stop" || id === "find.cancel")).toEqual([]);
    expect(controller.snapshot().session).toBe(running.session);
    expect(backend.starts()).toHaveLength(1);
    expect(resultRows()).toBe(HITS.length);
  });

  it("keeps the row and says why when a delete fails", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search", saved: SEEDED });
    await settle();
    await openSaved();
    backend.setSavedFailure(
      apiError("SavedSearchIo", "saved-searches store I/O error: disk full", "free some space, then retry"),
    );

    await press(row("Alpha"), "find-saved-delete");
    await press(row("Alpha"), "find-saved-delete-confirm");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toContain("disk full");
    expect(rowNames()).toEqual(["Alpha", "Here"]);
    expect(backend.savedNow()).toHaveLength(2);
  });
});

describe("Saved searches page — Recent searches", () => {
  const recentDrafts = (count: number): FindCriteriaDraft[] =>
    Array.from({ length: count }, (_, index) => draftFromArgs({ name: `recent-${index}.txt` }));

  function recentRows(): HTMLElement[] {
    return [...document.querySelectorAll<HTMLElement>('[data-testid="find-recent-row"]')];
  }

  it("stays out of the way while recording is off, and says how to turn it on", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await openSaved();

    expect(recentRows()).toEqual([]);
    expect(maybeTestId("find-recent-list")).toBeNull();
    expect(byTestId("find-recent-off").textContent).toMatch(/off/i);
    expect(byTestId("find-recent-off").textContent).toMatch(/content/i);
    expect(backend.recordingNow()).toBe(false);
  });

  it("turns recording on only when asked, and reports it", async () => {
    const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    await openSaved();

    await clickTestId("find-recent-enable");

    expect(backend.commands).toContainEqual({ UpdateSettings: { record_recent_searches: true } });
    expect(backend.recordingNow()).toBe(true);
    expect(maybeTestId("find-recent-off")).toBeNull();
    expect(byTestId("find-recent-empty").textContent).toMatch(/no recent searches/i);
    expect(feedback().dataset.tone).toBe("success");
  });

  it("focuses File name without browser suggestions and recalls history only on request", async () => {
    const recent = recentDrafts(1);
    const { backend } = mountFind({ hits: HITS, recording: true, recent });
    await settle();
    const name = input("find-name-input");
    expect(document.activeElement).toBe(name);
    expect(name.autocomplete).toBe("off");
    expect(byTestId("find-recent-toggle").getAttribute("aria-expanded")).toBe("false");
    await clickTestId("find-recent-toggle");
    await key(byTestId("find-history-load"), "Escape");
    expect(document.activeElement).toBe(name);
    expect(maybeTestId("find-history-load")).toBeNull();
    await clickTestId("find-recent-toggle");
    await clickTestId("find-history-load");
    expect(name.value).toBe(recent[0]!.name);
    expect(backend.starts()).toHaveLength(0);
  });

  it("uses arrows inside history without moving the results cursor", async () => {
    const { controller } = await searched({ hits: HITS, recording: true, recent: recentDrafts(2) });
    const before = controller.snapshot().cursorHit;
    await clickTestId("find-recent-toggle");
    const items = document.querySelectorAll<HTMLElement>('[data-testid="find-history-load"]');
    items[0]!.focus();
    await key(items[0]!, "ArrowDown");
    expect(document.activeElement).toBe(items[1]);
    expect(controller.snapshot().cursorHit).toBe(before);
    items[1]!.dispatchEvent(new FocusEvent("focusout", { bubbles: true, relatedTarget: null }));
    expect(byTestId("find-recent-toggle").getAttribute("aria-expanded")).toBe("true");
    byTestId("find-results").dispatchEvent(new Event("pointerdown", { bubbles: true }));
    expect(byTestId("find-recent-toggle").getAttribute("aria-expanded")).toBe("false");
  });

  it("lists the recent searches newest first and loads one as a draft only", async () => {
    const recent = recentDrafts(10);
    const { backend, controller } = await searched({ hits: HITS, recording: true, recent });
    // The search above was recorded too: the history is newest first.
    const before = controller.snapshot();
    await openSaved();
    expect(recentRows()).toHaveLength(10);
    expect(recentRows()[0]!.textContent).toContain("txt");
    expect(recentRows()[1]!.textContent).toContain(recent[0]!.name);

    await press(recentRows()[3]!, "find-recent-load");

    expect(input("find-name-input").value).toBe(recent[2]!.name);
    expect(backend.starts()).toHaveLength(1);
    expect(controller.snapshot().session).toBe(before.session);
    expect(resultRows()).toBe(HITS.length);
    expect(byTestId("find-draft-notice").textContent).toMatch(/nothing has (run|started)/i);
  });

  it("clears the history and reports it", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      recording: true,
      recent: recentDrafts(3),
    });
    await settle();
    await openSaved();
    expect(recentRows()).toHaveLength(3);

    await clickTestId("find-recent-clear");

    expect(backend.executed()).toContain("find.recent.clear");
    expect(backend.recentNow()).toEqual([]);
    expect(recentRows()).toEqual([]);
    expect(byTestId("find-recent-empty")).toBeTruthy();
    expect(feedback().dataset.tone).toBe("success");
    expect(backend.recordingNow(), "clearing does not turn recording off").toBe(true);
  });

  it("turns recording off, which forgets the history", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      recording: true,
      recent: recentDrafts(2),
    });
    await settle();
    await openSaved();

    await clickTestId("find-recent-disable");

    expect(backend.commands).toContainEqual({ UpdateSettings: { record_recent_searches: false } });
    expect(backend.recordingNow()).toBe(false);
    expect(backend.recentNow()).toEqual([]);
    expect(byTestId("find-recent-off")).toBeTruthy();
    expect(recentRows()).toEqual([]);
  });

  it("keeps the history when clearing fails", async () => {
    const { backend } = mountFind({
      hits: HITS,
      activePanePath: "/search",
      recording: true,
      recent: recentDrafts(2),
    });
    await settle();
    await openSaved();
    backend.setSavedFailure(apiError("SavedSearchIo", "history file is read-only", "make it writable"));

    await clickTestId("find-recent-clear");

    expect(feedback().dataset.tone).toBe("error");
    expect(feedback().textContent).toContain("read-only");
    expect(recentRows()).toHaveLength(2);
    expect(backend.recentNow()).toHaveLength(2);
  });
});

describe("Reset criteria", () => {
  it("returns the draft to the defaults and leaves the results and label alone", async () => {
    const { backend, controller } = await searched({
      hits: HITS,
      saved: [{ name: "Rich", criteria: RICH }],
    });
    await openSaved();
    await press(row("Rich"), "find-saved-load");
    await openSaved();
    const before = controller.snapshot();
    expect(input("find-name-input").value).not.toBe("");

    await clickTestId("find-reset-criteria");

    const defaults = defaultFindForm("/search");
    const form = controller.snapshot().form;
    expect(form).toEqual(defaults);
    expect(feedback().textContent).toMatch(/reset/i);
    // No search started, none replaced: same session, rows and label.
    expect(backend.starts()).toHaveLength(1);
    const after = controller.snapshot();
    expect(after.session).toBe(before.session);
    expect(after.total).toBe(before.total);
    expect(after.query).toEqual(before.query);
    expect(input("find-name-input").value).toBe("");
    expect(input("find-content-input").value).toBe("");
    expect(byTestId<HTMLSelectElement>("find-scope").value).toBe("current_pane");
    expect(maybeTestId("find-loaded-roots")).toBeNull();
    expect(resultRows()).toBe(HITS.length);
    expect(byTestId("find-submitted-summary").textContent).toContain("txt");
  });
});
