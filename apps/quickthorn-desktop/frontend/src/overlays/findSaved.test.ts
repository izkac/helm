/**
 * workspace-find-redesign task 7.3 — how saved / recent criteria become a
 * dialog draft and back (`formFromCriteria`, `savedCriteriaArgs`), how they
 * are summarised, and how core's typed saved-search refusals read.
 *
 * Expected values come from the criteria fixtures below: the draft is built
 * from them, and the args it sends must rebuild the same criteria (through
 * the fake core's canonical mapping) — so a criterion the mapping drops or
 * bends shows as a diff.
 */
import { describe, expect, it } from "vitest";

import type { FindCriteriaDraft } from "../generated/api";

import {
  criteriaSummary,
  defaultFindForm,
  formFromCriteria,
  savedCriteriaArgs,
  savedSearchProblem,
} from "./find";
import { apiError, draftFromArgs } from "./findTestBackend";

const BASE = defaultFindForm("/here");

function loaded(criteria: FindCriteriaDraft, roots: ("available" | "unavailable")[] = []) {
  const result = formFromCriteria(criteria, roots, BASE);
  if ("error" in result) throw new Error(result.error);
  return result.form;
}

describe("formFromCriteria", () => {
  it("rebuilds the same criteria for every field the dialog holds", () => {
    const criteria = draftFromArgs({
      name: "^rep.*\\.md$",
      name_mode: "regex",
      name_target: "relative_path",
      name_match_case: true,
      content: "Total",
      content_mode: "regex",
      content_whole_word: true,
      scope: "custom",
      roots: [{ path: "/a" }, { path: "/b" }],
      target: "dirs",
      size_min: 1000,
      size_max: 2 * 1024 ** 3,
      modified: { kind: "within", amount: 2, unit: "weeks" },
      hidden: "exclude",
      exclude_files: ["*.bak"],
      exclude_folders: ["build", "dist"],
      extension_groups: ["images"],
      max_depth: 4,
    });

    const form = loaded(criteria, ["available", "available"]);
    const sent = savedCriteriaArgs(form);

    expect("args" in sent).toBe(true);
    expect(draftFromArgs("args" in sent ? sent.args : {})).toEqual(criteria);
  });

  it("writes sizes in the largest exact unit and plain bytes otherwise", () => {
    const form = loaded(draftFromArgs({ size_min: 500 * 1024, size_max: 1001 }));
    expect(form.sizeMin).toBe("500K");
    expect(form.sizeMax).toBe("1001");
  });

  it("keeps a modified range's time zone", () => {
    const form = loaded(
      draftFromArgs({ modified: { kind: "range", from: "2026-01-01", timezone: "Europe/Ljubljana" } }),
    );
    expect(form.modified).toBe("range");
    expect(form.modifiedFrom).toBe("2026-01-01");
    expect(form.modifiedTimezone).toBe("Europe/Ljubljana");
    const sent = savedCriteriaArgs(form);
    expect("args" in sent && sent.args.modified).toEqual({
      kind: "range",
      from: "2026-01-01",
      timezone: "Europe/Ljubljana",
    });
  });

  it("uses the Search in field for one local folder and keeps remote roots verbatim", () => {
    const one = loaded(draftFromArgs({ scope: "custom", roots: [{ path: "/only" }] }), ["available"]);
    expect(one.root).toBe("/only");
    expect(one.roots).toEqual([]);

    const remote = {
      path: "sftp://nas/x",
      remote: { protocol: "sftp" as const, host: "nas", port: 22, root: "/", relative_path: "x", username: "me" },
    };
    const two = loaded(draftFromArgs({ scope: "custom", roots: [remote] }), ["unavailable"]);
    expect(two.roots).toEqual([
      { path: remote.path, remote: remote.remote, unavailable: true },
    ]);
    const sent = savedCriteriaArgs(two);
    expect("args" in sent && sent.args.roots).toEqual([remote]);
  });

  it("keeps a pane scope as the scope and the dialog's own folder", () => {
    const form = loaded(draftFromArgs({ scope: "both_panes" }));
    expect(form.scope).toBe("both_panes");
    expect(form.root).toBe(BASE.root);
  });

  it("holds several file types (task 7.7) and saves every one of them back", () => {
    const criteria = draftFromArgs({ extension_groups: ["documents", "images"] });
    const result = formFromCriteria(criteria, [], BASE);
    expect("error" in result, "a several-type search loads").toBe(false);
    const form = loaded(criteria);
    expect(form.fileTypes).toEqual(["documents", "images"]);
    const sent = savedCriteriaArgs(form);
    expect(draftFromArgs("args" in sent ? sent.args : {}).extension_groups).toEqual(["documents", "images"]);
  });
});

describe("savedCriteriaArgs", () => {
  it("saves the current folder as a scope, not as the folder that was active", () => {
    const form = { ...defaultFindForm("/here"), name: "*.rs" };
    const sent = savedCriteriaArgs(form);
    expect("args" in sent && sent.args).toEqual({ name: "*.rs", scope: "current_pane" });
  });

  it("saves a typed folder as a custom location", () => {
    const form = { ...defaultFindForm("/here"), name: "*.rs", scope: "custom" as const, root: "/typed" };
    const sent = savedCriteriaArgs(form);
    expect("args" in sent && sent.args).toEqual({ name: "*.rs", root: "/typed" });
  });

  it("does not need a selection to save a selected-folders search", () => {
    const form = { ...defaultFindForm("/here"), scope: "selected_folders" as const };
    const sent = savedCriteriaArgs(form);
    expect("args" in sent && sent.args.scope).toBe("selected_folders");
  });

  it("refuses a malformed draft with the field's own message", () => {
    const form = { ...defaultFindForm("/here"), sizeMin: "abc" };
    const sent = savedCriteriaArgs(form);
    expect("error" in sent && sent.error).toBe("Invalid minimum size: abc");
  });
});

describe("criteriaSummary", () => {
  it("names the pattern, the text, the options and the places", () => {
    const summary = criteriaSummary(
      draftFromArgs({
        name: "*.md",
        content: "alpha",
        content_mode: "not_contains",
        scope: "custom",
        roots: [{ path: "/docs" }, { path: "/logs" }],
        max_depth: 3,
        hidden: "exclude",
      }),
    );
    expect(summary).toContain("*.md");
    expect(summary).toContain("alpha");
    expect(summary).toContain("Depth 3");
    expect(summary).toContain("/docs");
    expect(summary).toContain("+ 1 more");
    expect(summary).toContain("No hidden");
  });

  it("calls an empty name pattern Any name and a pane scope by its label", () => {
    expect(criteriaSummary(draftFromArgs({ scope: "both_panes" }))).toBe("Any name · Both pane folders");
  });
});

describe("savedSearchProblem", () => {
  const problem = (kind: unknown, reason = "core says", action?: string) =>
    savedSearchProblem(apiError(kind, reason, action));

  it("tells a taken name apart, so Overwrite can be offered", () => {
    expect(problem("SavedSearchNameTaken").kind).toBe("name_taken");
  });

  it("explains name problems", () => {
    expect(problem({ SavedSearchNameInvalid: { problem: { kind: "empty" } } }).message).toMatch(/name/i);
    expect(
      problem({ SavedSearchNameInvalid: { problem: { kind: "too_long", max_bytes: 120 } } }).message,
    ).toContain("120");
    expect(
      problem({ SavedSearchNameInvalid: { problem: { kind: "control_character" } } }).message,
    ).toMatch(/control/i);
  });

  it("explains a full list, a newer file and I/O, keeping core's action", () => {
    expect(problem({ SavedSearchLimitReached: { max: 100 } }).message).toContain("100");
    const newer = problem({ SavedSearchUnsupportedVersion: { found: 3, supported: 1 } }, "declares version 3");
    expect(newer.kind).toBe("unsupported_version");
    expect(newer.message).toContain("version 3");
    const io = problem("SavedSearchIo", "access is denied", "check permissions, then retry");
    expect(io.kind).toBe("io");
    expect(io.message).toContain("access is denied");
    expect(io.message).toContain("check permissions, then retry");
  });

  it("never lets API names into the wording, whatever action core attached", () => {
    const leaks = /Query::|Command::|find.[a-z_.]+|overwrite/;
    const cases: [unknown, string][] = [
      ["UnknownSavedSearch", "re-read Query::SavedSearches for the current names"],
      ["UnknownRecentSearch", "re-read Query::RecentSearches for the current history"],
      ["SavedSearchNameTaken", "choose another name, or save again with overwrite to replace it"],
      [{ SavedSearchNameInvalid: { problem: { kind: "empty" } } }, "enter a name"],
      [{ SavedSearchLimitReached: { max: 100 } }, "delete a saved search you no longer need, or replace one"],
    ];
    for (const [kind, action] of cases) {
      const said = problem(kind, "core reason", action);
      expect(said.message, JSON.stringify(kind)).not.toMatch(leaks);
    }
    expect(problem("UnknownSavedSearch", "x", "re-read Query::SavedSearches").message).toMatch(
      /no longer/i,
    );
    expect(problem("UnknownRecentSearch", "x", "re-read Query::RecentSearches").message).toMatch(
      /no longer/i,
    );
  });

  it("reads the wrapped shape the bridge rejects with", () => {
    const wrapped = { api: apiError("SavedSearchNameTaken", "exists") };
    expect(savedSearchProblem(wrapped).kind).toBe("name_taken");
  });

  it("falls back to core's reason for anything else", () => {
    const other = savedSearchProblem(new Error("boom"));
    expect(other.kind).toBe("other");
    expect(other.message).toContain("boom");
  });
});
