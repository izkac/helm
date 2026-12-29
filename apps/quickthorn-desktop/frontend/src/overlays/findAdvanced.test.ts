/**
 * workspace-find-redesign task 3.2 — the Advanced criteria the core accepts
 * today (`find.start`'s typed model, 6.1–6.5) as the controller marshals,
 * validates, counts and summarizes them:
 *
 * - defaults keep legacy behavior and send nothing new; every non-default
 *   typed criterion is sent under its own `find.start` argument, and the
 *   legacy shared flags keep their meaning (no contradicting pair is ever
 *   sent — core refuses `match_case: true` beside `content_match_case: false`);
 * - reversed size or date bounds, malformed dates/ages and path-shaped
 *   exclusions are refused on their own field before dispatch;
 * - core's `InvalidFindCriteria { field }` names map to the owning field;
 * - the Advanced tab count and the Search-page summary expose off-page
 *   criteria; the submitted query (not the draft) is what results are
 *   labelled with, and a remote root reads as its location, not a URI.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { CoreError } from "../coreError";
import type { FindQueryInfo } from "../generated/api";

import {
  advancedOptionCount,
  advancedSummary,
  buildFindStartArgs,
  COMMON_PROJECT_EXCLUDED_FOLDERS,
  createFindController,
  defaultFindForm,
  findFieldPage,
  refusedFindField,
  submittedLocations,
  submittedSummary,
  validateFindForm,
  withCommonProjectExclusions,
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

const BASE = { name: "x", root: "/search" };

describe("Advanced criteria on the wire", () => {
  it("sends nothing new for the defaults", () => {
    expect(args({})).toEqual(BASE);
    expect(args({ content: "needle" })).toEqual({ ...BASE, content: "needle" });
  });

  it("sends each non-default name criterion under its own argument", () => {
    expect(args({ nameMode: "exact" })).toEqual({ ...BASE, name_mode: "exact" });
    expect(args({ nameMode: "wildcard" })).toEqual({ ...BASE, name_mode: "wildcard" });
    // Regex keeps the legacy flag (`regex: true` = `name_mode: regex`).
    expect(args({ nameMode: "regex", regex: true })).toEqual({ ...BASE, regex: true });
    expect(args({ nameTarget: "relative_path" })).toEqual({ ...BASE, name_target: "relative_path" });
  });

  it("keeps name and content case independent without a contradicting pair", () => {
    // Name case only, with content: content stays insensitive.
    expect(args({ content: "c", matchCase: true, contentMatchCase: false })).toEqual({
      ...BASE,
      content: "c",
      name_match_case: true,
    });
    // Content case only.
    expect(args({ content: "c", matchCase: false, contentMatchCase: true })).toEqual({
      ...BASE,
      content: "c",
      content_match_case: true,
    });
    // Both: the legacy shared flag.
    expect(args({ content: "c", matchCase: true, contentMatchCase: true })).toEqual({
      ...BASE,
      content: "c",
      match_case: true,
    });
    // Legacy callers (no content override) keep the shared meaning.
    expect(args({ content: "c", matchCase: true })).toEqual({ ...BASE, content: "c", match_case: true });
  });

  it("sends content options only with content text (core refuses them alone)", () => {
    expect(args({ content: "c", contentMode: "not_contains" })).toEqual({
      ...BASE,
      content: "c",
      content_mode: "not_contains",
    });
    expect(args({ content: "c", contentMode: "regex" })).toMatchObject({ content_mode: "regex" });
    expect(args({ contentMode: "not_contains", contentMatchCase: true })).toEqual(BASE);
  });

  it("sends hidden handling and basename exclusions as lists", () => {
    expect(args({ hidden: "exclude" })).toEqual({ ...BASE, hidden: "exclude" });
    expect(args({ excludeFiles: " *.log ; *.tmp;", excludeFolders: "node_modules" })).toEqual({
      ...BASE,
      exclude_files: ["*.log", "*.tmp"],
      exclude_folders: ["node_modules"],
    });
  });

  it("sends typed modified ages and a local calendar range", () => {
    expect(args({ modified: "within", modifiedAmount: "3", modifiedUnit: "weeks" })).toEqual({
      ...BASE,
      modified: { kind: "within", amount: 3, unit: "weeks" },
    });
    expect(args({ modified: "older_than", modifiedAmount: "2", modifiedUnit: "years" })).toEqual({
      ...BASE,
      modified: { kind: "older_than", amount: 2, unit: "years" },
    });
    expect(args({ modified: "range", modifiedFrom: "2026-01-01", modifiedTo: "2026-01-31" })).toEqual({
      ...BASE,
      modified: { kind: "range", from: "2026-01-01", to: "2026-01-31", timezone: "local" },
    });
    expect(args({ modified: "range", modifiedTo: "2026-01-31" })).toEqual({
      ...BASE,
      modified: { kind: "range", to: "2026-01-31", timezone: "local" },
    });
    // The legacy presets stay the legacy argument.
    expect(args({ modified: "7" })).toEqual({ ...BASE, modified_within_days: 7 });
  });

  it("fills the opt-in common-project preset visibly, from core's own list", () => {
    const api = readFileSync(new URL("../../../../../crates/quickthorn-api/src/lib.rs", import.meta.url), "utf8");
    const declared = api.match(/FIND_COMMON_PROJECT_EXCLUDED_FOLDERS:[^=]*=\s*\[([^\]]*)\]/)?.[1];
    expect(declared, "core declares the preset").toBeDefined();
    const core = [...declared!.matchAll(/"([^"]*)"/g)].map((match) => match[1]);
    expect([...COMMON_PROJECT_EXCLUDED_FOLDERS]).toEqual(core);
    expect(withCommonProjectExclusions("")).toBe(core.join("; "));
    // Existing patterns stay, nothing is duplicated.
    expect(withCommonProjectExclusions("build; node_modules")).toBe(
      ["build", "node_modules", ...core.filter((name) => name !== "node_modules")].join("; "),
    );
  });
});

describe("validation on the owning field", () => {
  it("identifies reversed size bounds on the maximum", () => {
    expect(validateFindForm(form({ sizeMin: "2M", sizeMax: "1M" }))).toEqual({
      field: "sizeMax",
      message: "Maximum size is smaller than the minimum",
    });
    expect(validateFindForm(form({ sizeMin: "1M", sizeMax: "1024K" }))).toBeNull();
  });

  it("identifies reversed, malformed and missing dates", () => {
    expect(
      validateFindForm(form({ modified: "range", modifiedFrom: "2026-02-01", modifiedTo: "2026-01-31" })),
    ).toEqual({ field: "modifiedTo", message: "End date is before the start date" });
    expect(validateFindForm(form({ modified: "range", modifiedFrom: "2026-02-30" }))).toEqual({
      field: "modifiedFrom",
      message: "Enter a real date (YYYY-MM-DD)",
    });
    expect(validateFindForm(form({ modified: "range" }))).toEqual({
      field: "modifiedFrom",
      message: "Enter a start or an end date",
    });
  });

  it("refuses ages outside 1 to 100000", () => {
    for (const raw of ["", "0", "1.5", "100001", "-2"]) {
      expect(validateFindForm(form({ modified: "within", modifiedAmount: raw })), raw).toEqual({
        field: "modifiedAmount",
        message: "Enter a whole number from 1 to 100000",
      });
    }
    expect(validateFindForm(form({ modified: "older_than", modifiedAmount: "100000" }))).toBeNull();
  });

  it("refuses path-shaped exclusion patterns", () => {
    expect(validateFindForm(form({ excludeFolders: "src/target" }))).toEqual({
      field: "excludeFolders",
      message: "Use folder names, not paths: src/target",
    });
    expect(validateFindForm(form({ excludeFiles: "a\\b.txt" }))).toEqual({
      field: "excludeFiles",
      message: "Use file names, not paths: a\\b.txt",
    });
  });

  it("puts every new field on its page", () => {
    for (const field of ["name", "content"] as const) expect(findFieldPage(field)).toBe("search");
    for (const field of [
      "modified",
      "modifiedAmount",
      "modifiedFrom",
      "modifiedTo",
      "excludeFiles",
      "excludeFolders",
    ] as const) {
      expect(findFieldPage(field)).toBe("advanced");
    }
  });

  it("maps core's InvalidFindCriteria field names to the owning field", () => {
    const refused = (field: string) =>
      refusedFindField(
        new CoreError({
          kind: { InvalidFindCriteria: { field, problem: { kind: "invalid_value" } } },
          reason: "refused",
        }),
      );
    expect(refused("name")).toBe("name");
    expect(refused("content")).toBe("content");
    expect(refused("exclude_files[1]")).toBe("excludeFiles");
    expect(refused("exclude_folders[0]")).toBe("excludeFolders");
    expect(refused("modified.to")).toBe("modifiedTo");
    expect(refused("modified.from")).toBe("modifiedFrom");
    expect(refused("modified.amount")).toBe("modifiedAmount");
    expect(refused("modified.timezone")).toBe("modified");
    expect(refused("size_max")).toBe("sizeMax");
  });
});

describe("off-page criteria are exposed", () => {
  it("counts every active Advanced option, never the everyday ones", () => {
    expect(advancedOptionCount(form({ content: "c", maxDepth: "0", fileTypes: ["images"] }))).toBe(0);
    expect(
      advancedOptionCount(
        form({
          nameMode: "exact",
          nameTarget: "relative_path",
          contentMode: "not_contains",
          contentMatchCase: true,
          hidden: "exclude",
          excludeFiles: "*.log",
          excludeFolders: ".git",
          modified: "range",
          modifiedFrom: "2026-01-01",
        }),
      ),
    ).toBe(8);
    // A pinned "off" content case is the default, not an option.
    expect(advancedOptionCount(form({ matchCase: true, contentMatchCase: false }))).toBe(1);
  });

  it("summarizes the active Advanced options for the Search page", () => {
    expect(advancedSummary(form())).toEqual([]);
    expect(
      advancedSummary(
        form({
          matchCase: true,
          contentMatchCase: false,
          nameMode: "exact",
          target: "files",
          sizeMin: "500K",
          hidden: "exclude",
          excludeFolders: ".git; target",
          modified: "older_than",
          modifiedAmount: "2",
          modifiedUnit: "weeks",
        }),
      ),
    ).toEqual([
      "Exact name",
      "Name case",
      "Files only",
      "≥ 500K",
      "Older than 2 weeks",
      "No hidden",
      "Skip folders: .git; target",
    ]);
  });
});

function query(partial: Partial<FindQueryInfo> = {}): FindQueryInfo {
  return {
    name: { text: "*.txt", truncated: false },
    root: { text: "/search", truncated: false },
    roots: [{ path: { text: "/search", truncated: false } }],
    match_case: false,
    regex: false,
    whole_words: false,
    target: "all",
    ...partial,
  };
}

describe("the submitted query labels the results", () => {
  it("summarizes what was searched, from the query core recorded", () => {
    expect(submittedSummary(query())).toEqual(["“*.txt”"]);
    expect(
      submittedSummary(
        query({
          content: { text: "needle", truncated: false },
          content_mode: "not_contains",
          target: "files",
          size_min: 512000,
          hidden: "exclude",
          exclude_folders: [".git"],
          max_depth: 0,
        }),
      ),
    ).toEqual(["“*.txt”", "without “needle”", "Files only", "≥ 500 KB", "No hidden", "Skip folders: .git", "Depth 0"]);
    expect(submittedSummary(query({ name: { text: "", truncated: false } }))).toEqual(["Any name"]);
  });

  it("names a remote root by its location, keeping the real path on demand", () => {
    const remote = query({
      roots: [
        {
          path: { text: "/run/user/1000/gvfs/sftp:host=nas,user=irena/srv/photos", truncated: false },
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
    expect(submittedLocations(remote)).toEqual([
      {
        label: "SFTP · irena@nas · photos",
        path: "/run/user/1000/gvfs/sftp:host=nas,user=irena/srv/photos",
        remote: true,
      },
    ]);
    const smb = query({
      roots: [
        {
          path: { text: "\\\\server\\share\\docs", truncated: false },
          remote: { protocol: "smb", host: "server", share: "share", relative_path: "docs" },
        },
      ],
    });
    expect(submittedLocations(smb)[0]!.label).toBe("SMB · server · share · docs");
    // A local root is its own path — nothing is fabricated.
    expect(submittedLocations(query())).toEqual([{ label: "/search", path: "/search", remote: false }]);
  });
});

describe("production wiring", () => {
  it("the shell hands the dialog the active tab, so Selected folders knows the selection", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    const mount = main.slice(main.indexOf("<FindOverlay"), main.indexOf("/>", main.indexOf("<FindOverlay")));
    expect(mount).toMatch(/activeTab=\{activeTabId\(\) \?\? undefined\}/);
  });
});

describe("controller: submitted versus draft", () => {
  it("marks an edited draft as changed without relabelling the results", async () => {
    const backend = findBackend({ hits: [{ path: "/search/a.txt" }] });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    find.setOpen(true);
    find.setForm({ name: "a", root: "/search" });
    expect(find.snapshot().draftChanged, "nothing submitted yet").toBe(false);
    await find.start();
    expect(find.snapshot().draftChanged).toBe(false);

    find.setForm({ name: "b", sizeMin: "1K" });
    expect(find.snapshot().draftChanged).toBe(true);
    expect(find.snapshot().query?.name.text).toBe("a");

    find.setForm({ name: "a", sizeMin: "" });
    expect(find.snapshot().draftChanged, "back to what was searched").toBe(false);
  });

  it("refuses reversed bounds before dispatch and keeps the previous results", async () => {
    const backend = findBackend({ hits: [{ path: "/search/a.txt" }, { path: "/search/b.txt" }] });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    find.setOpen(true);
    find.setForm({ name: "txt", root: "/search" });
    await find.start();
    const before = find.snapshot();

    find.setForm({ sizeMin: "10M", sizeMax: "1K" });
    await find.start();
    const after = find.snapshot();
    expect(backend.starts()).toHaveLength(1);
    expect(after.errorField).toBe("sizeMax");
    expect(after.hits).toEqual(before.hits);
    expect(after.session).toBe(before.session);
    expect(after.query).toEqual(before.query);
  });

  it("refuses Selected folders when the active pane has nothing selected", async () => {
    const backend = findBackend({ hits: [], selectedCount: 0 });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    await find.loadSelection(3);
    expect(find.snapshot().selectedCount).toBe(0);
    expect(backend.queries).toContainEqual({ SelectionSummary: { tab: 3 } });
    find.setOpen(true);
    find.setForm({ name: "x", scope: "selected_folders" });
    await find.start();
    expect(backend.starts()).toEqual([]);
    expect(find.snapshot().errorField).toBe("scope");
    expect(find.snapshot().error).toBe("No folders are selected in the active pane");
  });
});

describe("a refused Search leaves a running search observed", () => {
  /** Interval stand-ins: live timers by id, run on demand. */
  function manualTimers() {
    const live = new Map<number, () => void>();
    let next = 1;
    return {
      setInterval: ((fn: () => void) => {
        live.set(next, fn);
        return next++;
      }) as unknown as typeof setInterval,
      clearInterval: ((id: number) => {
        live.delete(id);
      }) as unknown as typeof clearInterval,
      live,
      async tick() {
        for (const fn of [...live.values()]) fn();
        for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
      },
    };
  }

  for (const [label, refuse] of [
    ["by the dialog (reversed size bounds)", false],
    ["by core (InvalidFindCriteria)", true],
  ] as const) {
    it(`keeps polling after a refusal ${label}, and sees the walk settle`, async () => {
      const timers = manualTimers();
      let refusing = false;
      const backend = findBackend({
        hits: [{ path: "/search/a.txt" }],
        complete: false,
        refuse: () =>
          refusing
            ? new CoreError({
                kind: { InvalidFindCriteria: { field: "content", problem: { kind: "invalid_regex" } } },
                reason: "bad content regex",
              })
            : null,
      });
      const find = createFindController({
        query: backend.query,
        dispatch: backend.dispatch,
        setInterval: timers.setInterval,
        clearInterval: timers.clearInterval,
      });
      find.setOpen(true);
      find.setForm({ name: "x", root: "/search" });
      await find.start();
      expect(find.snapshot().outcome).toBe("running");
      expect(find.snapshot().polling).toBe(true);

      if (refuse) {
        refusing = true;
        find.setForm({ content: "(", contentMode: "regex" });
      } else {
        find.setForm({ sizeMin: "10M", sizeMax: "1K" });
      }
      await find.start();
      const refused = find.snapshot();
      expect(refused.errorField).toBe(refuse ? "content" : "sizeMax");
      expect(backend.starts()).toHaveLength(refuse ? 2 : 1);
      expect(refused.polling, "the running search is still observed").toBe(true);
      expect(timers.live.size, "a poll timer is live").toBe(1);
      expect(refused.outcome).toBe("running");

      backend.settleAs("exhausted");
      await timers.tick();
      const settled = find.snapshot();
      expect(settled.outcome, "the later outcome is observed").toBe("exhausted");
      expect(settled.polling).toBe(false);
      expect(settled.hits).toHaveLength(1);
      expect(settled.errorField, "the refusal stays on its field").toBe(refuse ? "content" : "sizeMax");
    });
  }
});
