import { describe, expect, it, vi } from "vitest";

import type {
  Command,
  JobInfo,
  JobState,
  MultiRenamePreviewResult,
  MultiRenamePreviewRow,
  Query,
  QueryResult,
  UndoInfo,
} from "../generated/api";
import {
  applyDisabledReason,
  canApply,
  canUndo,
  createMultiRenameController,
  defaultMultiRenameRules,
  dismissMultiRename,
  insertMaskToken,
  multiRenameJobLabel,
  rowStatusClass,
  undoDisabledReason,
} from "./multirename";

function row(
  source: string,
  destination: string,
  status: MultiRenamePreviewRow["status"],
): MultiRenamePreviewRow {
  return { source, destination, status };
}

function previewResult(
  overrides: Partial<MultiRenamePreviewResult> & {
    rows?: MultiRenamePreviewRow[];
  } = {},
): MultiRenamePreviewResult {
  return {
    rows: overrides.rows ?? [],
    apply_job_id: overrides.apply_job_id ?? null,
    undo_slot_armed: overrides.undo_slot_armed ?? false,
    apply_job_completed: overrides.apply_job_completed ?? false,
  };
}

function undoInfo(
  state: UndoInfo["state"],
  sourceJobId: number | null = null,
  disabledReason: string | null = null,
): UndoInfo {
  return {
    state,
    source_job_id: sourceJobId,
    operation_label: sourceJobId == null ? null : "multi-rename",
    disabled_reason: disabledReason,
  };
}

function globalUndo(initial: UndoInfo | undefined = undoInfo("Empty")) {
  let current = initial;
  return {
    undo: () => current,
    refreshUndo: vi.fn(async () => {
      if (current == null) throw new Error("undo query has not landed");
      return current;
    }),
    set: (next: UndoInfo) => {
      current = next;
    },
  };
}

function job(partial: Partial<JobInfo> & Pick<JobInfo, "id" | "state">): JobInfo {
  return {
    id: partial.id,
    state: partial.state,
    verb: partial.verb ?? "multi-rename",
    progress: partial.progress ?? {
      bytes_done: 0,
      bytes_total: 0,
      items_done: 0,
      items_total: 0,
    },
    generation: partial.generation ?? 1,
    failure_count: partial.failure_count ?? 0,
    skipped: partial.skipped ?? 0,
    parked_on: partial.parked_on ?? null,
    awaiting_resume: partial.awaiting_resume ?? false,
  };
}

describe("defaultMultiRenameRules", () => {
  it("starts with empty search/replace and counter defaults matching core", () => {
    const rules = defaultMultiRenameRules();
    expect(rules.search).toBe("");
    expect(rules.replace).toBe("");
    expect(rules.counter_start).toBe(1);
    expect(rules.counter_step).toBe(1);
    expect(rules.counter_width).toBe(1);
    expect(rules.case).toBe("none");
    expect(rules.mask).toBe("");
    expect(rules.regex).toBe(false);
  });
});

describe("apply gating", () => {
  it("allows apply only when every row is ok or unchanged", () => {
    const clean = [
      row("a.txt", "a.bak", "ok"),
      row("b.txt", "b.txt", "unchanged"),
    ];
    // Discriminating: collision on a different destination than either source.
    const dirty = [
      row("a.txt", "same.bak", "collision"),
      row("b.txt", "same.bak", "collision"),
    ];
    expect(clean[0]!.destination).not.toBe(clean[1]!.destination);
    expect(dirty[0]!.destination).toBe(dirty[1]!.destination);

    expect(canApply(clean)).toBe(true);
    expect(applyDisabledReason(clean)).toBeNull();

    expect(canApply(dirty)).toBe(false);
    expect(applyDisabledReason(dirty)).toMatch(/collision/i);

    expect(canApply([row("a.txt", "", "invalid")])).toBe(false);
    expect(applyDisabledReason([row("a.txt", "", "invalid")])).toMatch(/invalid/i);

    expect(canApply([])).toBe(false);
    expect(applyDisabledReason([])).toMatch(/preview/i);
  });
});

describe("undo gating", () => {
  it("enables undo only when global Ready belongs to the completed apply job", () => {
    const mine = undoInfo("Ready", 41);
    expect(canUndo(undefined, 41, true)).toBe(false);
    expect(canUndo(mine, null, true)).toBe(false);
    expect(canUndo(mine, 41, false)).toBe(false);
    expect(canUndo(mine, 41, true)).toBe(true);

    expect(undoDisabledReason(undefined, null, false)).toMatch(/apply/i);
    expect(undoDisabledReason(mine, 41, false)).toMatch(/complet/i);
    expect(undoDisabledReason(mine, 41, true)).toBeNull();
  });

  it("explains that a newer global action replaced this dialog's undo", () => {
    const newerCopy = {
      ...undoInfo("Ready", 42),
      operation_label: "copy",
    };
    expect(canUndo(newerCopy, 41, true)).toBe(false);
    expect(undoDisabledReason(newerCopy, 41, true)).toMatch(
      /newer file action replaced/i,
    );
  });

  it("uses the authoritative global disabled reason", () => {
    const unavailable = undoInfo(
      "Unavailable",
      41,
      "Provider cannot safely reverse this rename",
    );
    expect(undoDisabledReason(unavailable, 41, true)).toBe(
      "Provider cannot safely reverse this rename",
    );
  });
});

describe("rowStatusClass", () => {
  it("maps each wire status to a distinct token-backed class", () => {
    const classes = (
      ["ok", "unchanged", "collision", "invalid"] as const
    ).map(rowStatusClass);
    expect(new Set(classes).size).toBe(4);
    expect(rowStatusClass("collision")).toContain("collision");
    expect(rowStatusClass("ok")).not.toBe(rowStatusClass("collision"));
  });
});

describe("multiRenameJobLabel", () => {
  it("describes active multi-rename jobs and stays quiet when none apply", () => {
    const running = job({
      id: 3,
      state: "Running" as JobState,
      progress: {
        bytes_done: 0,
        bytes_total: 0,
        items_done: 1,
        items_total: 2,
      },
    });
    const copy = job({ id: 4, state: "Running" as JobState, verb: "copy" });
    // Discriminating: a copy job must not look like multi-rename progress.
    expect(running.verb).not.toBe(copy.verb);

    expect(multiRenameJobLabel([copy, running])).toMatch(/multi-rename/i);
    expect(multiRenameJobLabel([copy, running])).toMatch(/Running/i);
    expect(multiRenameJobLabel([copy])).toBeNull();
    expect(multiRenameJobLabel([])).toBeNull();
  });
});

describe("createMultiRenameController", () => {
  it("preview dispatches file.multi_rename.preview then re-queries MultiRenamePreview", async () => {
    const rows = [
      row("alpha.txt", "alpha.bak", "ok"),
      row("beta.txt", "beta.bak", "ok"),
    ];
    // Discriminating: destinations differ so a collapse-to-one-row bug fails.
    expect(rows[0]!.destination).not.toBe(rows[1]!.destination);

    const commands: Command[] = [];
    const queries: Query[] = [];
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      queries.push(q);
      return { MultiRenamePreview: previewResult({ rows }) };
    });
    const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
      commands.push(c);
      return null;
    });

    const ctrl = createMultiRenameController({
      query: runQuery,
      dispatch,
      ...globalUndo(),
    });
    ctrl.setOpen(true);
    ctrl.setRules({ search: ".txt", replace: ".bak" });
    await ctrl.preview();

    expect(commands).toEqual([
      {
        Execute: {
          id: "file.multi_rename.preview",
          args: {
            mask: "",
            search: ".txt",
            replace: ".bak",
            regex: false,
            counter_start: 1,
            counter_step: 1,
            counter_width: 1,
            case: "none",
          },
        },
      },
    ]);
    expect(queries).toEqual(["MultiRenamePreview"]);
    const snap = ctrl.snapshot();
    expect(snap.rows).toEqual(rows);
    expect(snap.loading).toBe(false);
    expect(snap.error).toBeNull();
    expect(canApply(snap.rows)).toBe(true);
  });

  it("rule edits that re-preview replace rows from a fresh query", async () => {
    const first = [row("a.txt", "a.txt", "unchanged")];
    const second = [
      row("a.txt", "a.bak", "ok"),
      row("b.txt", "b.bak", "ok"),
    ];
    expect(first[0]!.destination).not.toBe(second[0]!.destination);
    expect(second).toHaveLength(2);

    let calls = 0;
    const runQuery = vi.fn(async (): Promise<QueryResult> => {
      calls += 1;
      return {
        MultiRenamePreview: previewResult({
          rows: calls === 1 ? first : second,
        }),
      };
    });
    const dispatch = vi.fn(async (): Promise<QueryResult | null> => null);

    const ctrl = createMultiRenameController({
      query: runQuery,
      dispatch,
      ...globalUndo(),
    });
    ctrl.setOpen(true);
    await ctrl.preview();
    expect(ctrl.snapshot().rows).toEqual(first);

    ctrl.setRules({ search: ".txt", replace: ".bak" });
    await ctrl.preview();
    expect(ctrl.snapshot().rows).toEqual(second);
    expect(ctrl.snapshot().rows[1]!.source).toBe("b.txt");
    expect(dispatch).toHaveBeenCalledTimes(2);
  });

  it("apply dispatches apply with current rules then re-queries preview + jobs", async () => {
    const beforeApply = previewResult({
      rows: [row("a.txt", "a.bak", "ok")],
      apply_job_completed: false,
    });
    const afterApply = previewResult({
      rows: [row("a.txt", "a.bak", "ok")],
      apply_job_id: 9,
      apply_job_completed: false,
    });
    expect(beforeApply.apply_job_id).not.toBe(afterApply.apply_job_id);

    let previewCalls = 0;
    const commands: Command[] = [];
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") {
        return {
          Jobs: [job({ id: 9, state: "Running" as JobState })],
        };
      }
      previewCalls += 1;
      return {
        MultiRenamePreview: previewCalls === 1 ? beforeApply : afterApply,
      };
    });
    const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
      commands.push(c);
      return null;
    });

    const global = globalUndo(
      undoInfo("Busy", null, "File work is still running"),
    );
    const ctrl = createMultiRenameController({
      query: runQuery,
      dispatch,
      ...global,
    });
    ctrl.setRules({ search: ".txt", replace: ".bak" });
    await ctrl.preview();
    expect(
      canUndo(
        ctrl.undoInfo(),
        ctrl.snapshot().applyJobId,
        ctrl.snapshot().applyJobCompleted,
      ),
    ).toBe(false);

    await ctrl.apply();
    const applyCmd = commands.find(
      (c) => typeof c === "object" && c !== null && "Execute" in c && c.Execute.id === "file.multi_rename.apply",
    );
    expect(applyCmd).toBeDefined();
    expect(applyCmd).toEqual({
      Execute: {
        id: "file.multi_rename.apply",
        args: {
          mask: "",
          search: ".txt",
          replace: ".bak",
          regex: false,
          counter_start: 1,
          counter_step: 1,
          counter_width: 1,
          case: "none",
        },
      },
    });
    expect(ctrl.snapshot().applyJobId).toBe(9);
    expect(ctrl.snapshot().applyJobCompleted).toBe(false);
    expect(ctrl.snapshot().jobs.some((j) => j.verb === "multi-rename")).toBe(true);
    expect(
      canUndo(
        ctrl.undoInfo(),
        ctrl.snapshot().applyJobId,
        ctrl.snapshot().applyJobCompleted,
      ),
    ).toBe(false);
    expect(undoDisabledReason(ctrl.undoInfo(), 9, false)).toMatch(/complet/i);
    expect(global.refreshUndo).toHaveBeenCalledTimes(1);
  });

  it("undo dispatches shared file.undo only when global status belongs to the apply", async () => {
    const applied = previewResult({
      rows: [row("a.bak", "a.bak", "unchanged")],
      apply_job_id: 41,
      apply_job_completed: true,
    });

    const commands: Command[] = [];
    const runQuery = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: [] };
      return { MultiRenamePreview: applied };
    });
    const global = globalUndo(undoInfo("Ready", 41));
    const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
      commands.push(c);
      if (
        typeof c !== "string" &&
        "Execute" in c &&
        c.Execute.id === "file.undo"
      ) {
        global.set(undoInfo("Busy", null, "Undo is running"));
      }
      return null;
    });

    const ctrl = createMultiRenameController({
      query: runQuery,
      dispatch,
      ...global,
    });
    await ctrl.refresh();
    expect(canUndo(ctrl.undoInfo(), ctrl.snapshot().applyJobId, true)).toBe(true);

    await ctrl.undo();
    // No `args` key — the command takes NoArgs and serde refuses `{}`.
    expect(commands).toEqual([{ Execute: { id: "file.undo" } }]);
    expect(ctrl.snapshot().applyJobId).toBe(41);
    expect(canUndo(ctrl.undoInfo(), ctrl.snapshot().applyJobId, true)).toBe(false);
  });

  it("never dispatches when a newer file action owns global undo", async () => {
    const applied = previewResult({
      rows: [row("a.bak", "a.bak", "unchanged")],
      apply_job_id: 41,
      apply_job_completed: true,
    });
    const dispatch = vi.fn(async (): Promise<QueryResult | null> => null);
    const ctrl = createMultiRenameController({
      query: vi.fn(async (q: Query): Promise<QueryResult> =>
        q === "Jobs" ? { Jobs: [] } : { MultiRenamePreview: applied },
      ),
      dispatch,
      ...globalUndo({
        ...undoInfo("Ready", 42),
        operation_label: "copy",
      }),
    });
    await ctrl.refresh();

    await expect(ctrl.undo()).rejects.toThrow(/newer file action replaced/i);
    expect(dispatch).not.toHaveBeenCalled();
  });

  it("refuses apply while any row is collision/invalid without dispatching", async () => {
    const dirty = previewResult({
      rows: [row("a.txt", "x", "collision"), row("b.txt", "x", "collision")],
    });
    const commands: Command[] = [];
    const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
      commands.push(c);
      return null;
    });
    const runQuery = vi.fn(async (): Promise<QueryResult> => ({
      MultiRenamePreview: dirty,
    }));

    const ctrl = createMultiRenameController({
      query: runQuery,
      dispatch,
      ...globalUndo(),
    });
    await ctrl.preview();
    expect(canApply(ctrl.snapshot().rows)).toBe(false);

    await expect(ctrl.apply()).rejects.toThrow(/collision|invalid|apply/i);
    // preview was dispatched; apply must not have been.
    const applyCalls = commands.filter(
      (c) =>
        typeof c === "object" &&
        c !== null &&
        "Execute" in c &&
        c.Execute.id === "file.multi_rename.apply",
    );
    expect(applyCalls).toHaveLength(0);
  });
});

describe("dismissMultiRename", () => {
  it("clears the open signal and restores pane focus", async () => {
    const clearOpen = vi.fn();
    const focusPane = vi.fn();
    await dismissMultiRename({ clearOpen, focusPane });
    expect(clearOpen).toHaveBeenCalledTimes(1);
    expect(focusPane).toHaveBeenCalledTimes(1);
  });
});

describe("UX-11 rename mask and regex", () => {
  it("inserts a token at the caret, replacing a selection", () => {
    expect(insertMaskToken("[N].[E]", "_[C]", 3, 3)).toEqual({ value: "[N]_[C].[E]", caret: 7 });
    expect(insertMaskToken("abc", "[N]", 0, 3)).toEqual({ value: "[N]", caret: 3 });
    // No caret known (never focused): append.
    expect(insertMaskToken("x", "[E]", null, null)).toEqual({ value: "x[E]", caret: 4 });
  });

  it("sends mask and regex with the rules", async () => {
    const commands: Command[] = [];
    const ctrl = createMultiRenameController({
      query: async () => ({ MultiRenamePreview: previewResult() }),
      dispatch: async (c) => {
        commands.push(c);
        return null;
      },
      ...globalUndo(),
    });
    ctrl.setRules({ mask: "[N]_[C].[E]", search: "^(a)", replace: "$1", regex: true });
    await ctrl.preview();
    const sent = (commands[0] as { Execute: { args: Record<string, unknown> } }).Execute.args;
    expect(sent).toMatchObject({ mask: "[N]_[C].[E]", search: "^(a)", replace: "$1", regex: true });
  });

  it("shows core's refusal inline and drops stale rows", async () => {
    let refuse = false;
    const ctrl = createMultiRenameController({
      query: async () => ({ MultiRenamePreview: previewResult({ rows: [row("a.txt", "b.txt", "ok")] }) }),
      dispatch: async () => {
        if (refuse) throw new Error("search is not a valid regular expression: unclosed group");
        return null;
      },
      ...globalUndo(),
    });
    await ctrl.preview();
    expect(ctrl.snapshot().rows).toHaveLength(1);

    refuse = true;
    ctrl.setRules({ search: "(", regex: true });
    await ctrl.preview();

    const snap = ctrl.snapshot();
    expect(snap.error).toMatch(/regular expression/);
    expect(snap.rows).toEqual([]);
    expect(snap.loading).toBe(false);
    expect(canApply(snap.rows)).toBe(false);
  });
});

it("revalidates exceptions after rule changes, applies the reviewed set and refuses a reordered selection", async () => {
  let generated = ["A", "B"];
  let sources = ["a", "b"];
  let explicit: string[] | null = null;
  const dispatch = vi.fn(async (command: Command) => {
    if (typeof command === "object" && "Execute" in command) {
      const args = command.Execute.args as { explicit_names?: string[] } | undefined;
      explicit = args?.explicit_names ?? null;
    }
    return null;
  });
  const ctrl = createMultiRenameController({
    ...globalUndo(), dispatch,
    query: async q => q === "Jobs" ? { Jobs: [] } : { MultiRenamePreview: {
      ...previewResult(), explicit_names: explicit,
      rows: sources.map((source, i) => row(source, (explicit ?? generated)[i]!, "ok")),
    } },
  });
  await ctrl.preview();
  await ctrl.editRow(1, "fixed");
  generated = ["A1", "B2"];
  ctrl.setRules({ mask: "[N][C]" });
  await ctrl.preview();
  expect(ctrl.snapshot().rows.map(r => r.destination)).toEqual(["A1", "fixed"]);
  await ctrl.apply();
  expect(dispatch).toHaveBeenLastCalledWith({ Execute: {
    id: "file.multi_rename.apply", args: { ...ctrl.snapshot().rules, explicit_names: ["A1", "fixed"] },
  } });
  sources = ["b", "a"];
  await ctrl.preview();
  expect(ctrl.snapshot().error).toContain("selection changed");
  expect(ctrl.snapshot().rows).toEqual([]);
  await expect(ctrl.apply()).rejects.toThrow();
  await ctrl.clearEdits();
  expect(ctrl.snapshot().editedRows.size).toBe(0);
  expect(ctrl.snapshot().error).toBeNull();
});
