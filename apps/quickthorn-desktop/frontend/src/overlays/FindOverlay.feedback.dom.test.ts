/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 7.6 follow-up (7.8 native acceptance
 * findings): what the Find dialog says about a refused criterion and about
 * intentional exclusions.
 *
 * - An invalid regular expression is core's typed `InvalidFindCriteria`
 *   (`problem: invalid_regex`) on its field; the dialog words it for a user —
 *   what is wrong with the pattern and what to do — never core's command
 *   names ("retry find.start").
 * - Folders and files skipped by the Skip criteria are counted by core
 *   (`FindCoverage.excluded_folders` / `excluded_files`); the dialog shows
 *   those counts as intentional exclusions, apart from skipped / incomplete
 *   coverage, and a search that excluded things can still be Complete.
 */
import { afterEach, describe, expect, it } from "vitest";

import { CoreError } from "../coreError";
import type { ApiError, FindCoverage } from "../generated/api";
import { exclusionSummary, findRefusalMessage } from "./find";
import {
  byTestId,
  clickTestId,
  maybeTestId,
  mountFind,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

afterEach(() => unmountAll());

const HITS = [{ path: "/search/a.txt" }, { path: "/search/b.txt" }];

/**
 * Core's refusal as the bridge delivers it: the regex engine's multi-line
 * diagnosis arrives with its whitespace collapsed onto one line (core
 * sanitizes reasons), so "parse error:" precedes the real "error: …".
 */
function regexRefusal(field: string, detail: string, action: string): CoreError {
  return new CoreError({
    kind: { InvalidFindCriteria: { field, problem: { kind: "invalid_regex" } } },
    target: field,
    reason: `invalid find ${field} regex \`(\`: regex parse error: ( ^ error: ${detail}`,
    action,
  } as ApiError);
}

/** No UI text may name a core command. */
const COMMAND_NAME = /\b(?:find|view|file|tab)\.[a-z_]+\b/;

describe("an invalid regular expression", () => {
  it("is worded for the user on the name field, without core's command names", async () => {
    const refusal = regexRefusal("name", "unclosed group", "fix the name regex and retry find.start");
    mountFind({ hits: HITS, activePanePath: "/search", refuse: () => refusal });
    await settle();
    await typeInto("find-name-input", "(unclosed");
    await clickTestId("find-start");

    const error = byTestId("find-name-error").textContent ?? "";
    expect(error).toMatch(/not a valid regular expression/i);
    expect(error, "core's own diagnosis is kept, and only it").toContain("(unclosed group)");
    expect(error).not.toMatch(/parse error|\^/);
    expect(error).not.toMatch(COMMAND_NAME);
    expect(error).not.toMatch(/retry/i);
    expect(document.activeElement).toBe(byTestId("find-name-input"));
  });

  it("is worded for the user on the content field too", async () => {
    const refusal = regexRefusal("content", "unopened group", "fix this criterion and retry find.start");
    mountFind({ hits: HITS, activePanePath: "/search", refuse: () => refusal });
    await settle();
    await typeInto("find-content-input", "a)(b");
    await clickTestId("find-start");

    const error = byTestId("find-content-error").textContent ?? "";
    expect(error).toMatch(/not a valid regular expression/i);
    expect(error).toContain("(unopened group)");
    expect(error).not.toMatch(COMMAND_NAME);
  });

  it("maps every criterion refusal without the command-shaped action", () => {
    const other = new CoreError({
      kind: { InvalidFindCriteria: { field: "max_depth", problem: { kind: "invalid_value" } } },
      target: "max_depth",
      reason: "the maximum depth must be a whole number",
      action: "fix this criterion and retry find.start",
    } as ApiError);
    expect(findRefusalMessage(other)).toBe("the maximum depth must be a whole number");
    // Anything that is not a criterion refusal keeps its full message.
    expect(findRefusalMessage(new Error("bridge down"))).toBe("bridge down");
  });
});

describe("intentional exclusions", () => {
  const excluded = (counts: Partial<FindCoverage>): FindCoverage => ({
    complete: true,
    roots: [{ state: "complete" }],
    ...counts,
  });

  async function searched(coverage: FindCoverage) {
    mountFind({ hits: HITS, activePanePath: "/search", coverage });
    await settle();
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
  }

  it("shows the excluded folder and file counts apart from skipped coverage, keeping Complete", async () => {
    const coverage = excluded({ excluded_folders: 2, excluded_files: 1 });
    await searched(coverage);

    const line = byTestId("find-exclusions");
    expect(shown(line)).toBe(true);
    expect(line.textContent).toContain(exclusionSummary(coverage)!);
    expect(line.textContent).toMatch(/excluded on purpose/i);
    expect(line.textContent).toContain("2 folders");
    expect(line.textContent).toContain("1 file");
    expect(byTestId("find-footer").textContent?.trim()).toMatch(/^Complete · 2 hits/);
    expect(maybeTestId("find-coverage"), "exclusions are not a coverage gap").toBeNull();
  });

  it("keeps exclusions and skipped items apart when both happened", async () => {
    await searched(excluded({ complete: false, excluded_folders: 3, skipped_unreadable: 1 }));
    expect(byTestId("find-exclusions").textContent).toContain("3 folders");
    const gaps = byTestId("find-coverage").textContent ?? "";
    expect(gaps).toContain("1 unreadable");
    expect(gaps, "the coverage gap line never counts exclusions").not.toMatch(/exclu/i);
  });

  it("says nothing about exclusions when none happened", async () => {
    await searched(excluded({ excluded_folders: 0, excluded_files: 0 }));
    expect(maybeTestId("find-exclusions")).toBeNull();
    expect(exclusionSummary(excluded({}))).toBeNull();
  });
});
