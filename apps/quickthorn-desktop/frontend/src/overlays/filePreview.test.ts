import { describe, expect, it, vi } from "vitest";
import { CoreError } from "../coreError";
import { archivePasswordGate } from "../keys/archivePasswords";

import type {
  Query,
  QueryResult,
  ViewMatchSpan,
  ViewNavigationState,
  ViewResult,
  ViewSearchState,
} from "../generated/api";
import {
  activatePreviewSearch,
  createFilePreviewController,
  segmentWindowLines,
  HEX_ROW_BYTES,
  PREVIEW_RELOAD_DEBOUNCE_MS,
  parseGotoLine,
} from "./filePreview";

function textView(overrides: {
  path?: string;
  lines: { line_index: number; byte_offset: number; text: string }[];
  spans?: { start: number; end: number; kind: "keyword" | "comment" | "string" }[];
  indexed_lines: number;
  exhausted?: boolean;
  file_size?: number;
  match_spans?: ViewMatchSpan[];
  navigation?: ViewNavigationState | null;
  search?: ViewSearchState | null;
}): ViewResult {
  return {
    path: overrides.path ?? "/f.txt",
    mode: "text",
    encoding: "utf8",
    file_size: overrides.file_size ?? 1000,
    payload: {
      Text: {
        lines: overrides.lines,
        spans: overrides.spans ?? [],
        exhausted: overrides.exhausted ?? false,
        indexed_lines: overrides.indexed_lines,
        match_spans: overrides.match_spans ?? [],
      },
    },
    navigation: overrides.navigation ?? null,
    search: overrides.search ?? null,
  };
}

function searchState(overrides: Partial<ViewSearchState> = {}): ViewSearchState {
  return {
    active_match: null,
    bytes_scanned: 0,
    criteria: { needle: "target", match_case: false },
    direction: "forward",
    failure: null,
    generation: 1,
    phase: "searching",
    total_bytes: 100,
    wrapped: false,
    ...overrides,
  };
}

describe("segmentWindowLines", () => {
  it("splits lines into plain and styled runs from concatenated-text spans", () => {
    const lines = [
      { line_index: 0, byte_offset: 0, text: "let x = 1; // note" },
      { line_index: 1, byte_offset: 19, text: 'say("hi")' },
    ];
    // "let" keyword [0,3); comment [11,18); string on line 2: concatenated
    // offset of '"hi"' = 19 (line 2 start) + 4 = 23 .. 27.
    const rows = segmentWindowLines(lines, [
      { start: 0, end: 3, kind: "keyword" },
      { start: 11, end: 18, kind: "comment" },
      { start: 23, end: 27, kind: "string" },
    ]);
    expect(rows[0]!.segments).toEqual([
      { text: "let", kind: "keyword" },
      { text: " x = 1; ", kind: "plain" },
      { text: "// note", kind: "comment" },
    ]);
    expect(rows[1]!.segments).toEqual([
      { text: "say(", kind: "plain" },
      { text: '"hi"', kind: "string" },
      { text: ")", kind: "plain" },
    ]);
    // Re-joining segments always reproduces the line exactly.
    for (const [i, row] of rows.entries()) {
      expect(row.segments.map((s) => s.text).join("")).toBe(lines[i]!.text);
    }
  });

  it("renders an empty line as one empty plain segment", () => {
    const rows = segmentWindowLines([{ line_index: 4, byte_offset: 9, text: "" }], []);
    expect(rows[0]!.segments).toEqual([{ text: "", kind: "plain" }]);
  });

  it("clips a span that crosses a line boundary to each line", () => {
    const lines = [
      { line_index: 0, byte_offset: 0, text: "/* open" },
      { line_index: 1, byte_offset: 8, text: "close */" },
    ];
    // One comment span across the whole window (0..16, spanning the \n).
    const rows = segmentWindowLines(lines, [{ start: 0, end: 16, kind: "comment" }]);
    expect(rows[0]!.segments).toEqual([{ text: "/* open", kind: "comment" }]);
    expect(rows[1]!.segments).toEqual([{ text: "close */", kind: "comment" }]);
  });
});

describe("the file-preview controller", () => {
  it("attaches, maps a text window, and reports extent and position", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () =>
        Promise.resolve({
          View: textView({
            lines: [{ line_index: 0, byte_offset: 0, text: "hello" }],
            indexed_lines: 40,
            file_size: 2000,
          }),
        }),
    });
    let notified = 0;
    controller.subscribe(() => {
      notified += 1;
    });
    await controller.attach();
    const snap = controller.snapshot();
    expect(snap.textRows?.[0]?.segments[0]?.text).toBe("hello");
    expect(snap.totalRows).toBe(40);
    expect(snap.position).toBe(0);
    expect(snap.loading).toBe(false);
    expect(notified).toBeGreaterThan(0);
  });

  it("computes hex totals from file size and reports byte position", async () => {
    const view: ViewResult = {
      path: "/f.bin",
      mode: "hex",
      encoding: null,
      file_size: 100,
      payload: {
        Hex: {
          rows: [{ offset: 32, hex: "..", ascii: ".." }],
        },
      },
    };
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: view }),
    });
    await controller.attach();
    const snap = controller.snapshot();
    expect(snap.totalRows).toBe(Math.ceil(100 / HEX_ROW_BYTES));
    expect(snap.position).toBeCloseTo(0.32);
  });

  it("treats a missing session as a blank slate, not an error", async () => {
    const controller = createFilePreviewController({
      source: "quick-view",
      query: () =>
        Promise.reject(
          Object.assign(new Error("no viewer session"), {
            api: { kind: "NoViewerSession", reason: "no viewer session", target: null, action: null },
          }),
        ),
    });
    await controller.attach();
    const snap = controller.snapshot();
    expect(snap.missing).toBe(true);
    expect(snap.error).toBeNull();
  });

  it("single-flights scroll fetches with one trailing rerun at the last viewport", async () => {
    const requests: { offset: number; len: number }[] = [];
    const resolvers: Array<(r: QueryResult) => void> = [];
    const controller = createFilePreviewController({
      source: "view",
      query: (q: Query) => {
        const args = typeof q === "object" && "View" in q ? q.View : null;
        requests.push({ offset: args!.offset, len: args!.len });
        return new Promise((resolve) => resolvers.push(resolve));
      },
    });
    const attached = controller.attach();
    // The serialized chain issues the fetch a microtask later.
    await Promise.resolve();
    await Promise.resolve();
    resolvers[0]!({
      View: textView({
        lines: [{ line_index: 0, byte_offset: 0, text: "l0" }],
        indexed_lines: 10_000,
      }),
    });
    await attached;
    expect(requests.length).toBe(1);

    // A burst of scroll events while a fetch is in flight: exactly one
    // fetch runs, and one trailing rerun lands at the LAST viewport.
    const viewport = (top: number) => ({ heightPx: 220, scrollTopPx: top, rowHeightPx: 22 });
    controller.ensureWindow(viewport(50_000));
    await Promise.resolve();
    await Promise.resolve();
    expect(requests.length).toBe(2);
    controller.ensureWindow(viewport(60_000));
    controller.ensureWindow(viewport(80_000));
    controller.ensureWindow(viewport(110_000));
    expect(requests.length).toBe(2);

    resolvers[1]!({
      View: textView({
        lines: [{ line_index: 2233, byte_offset: 22_330, text: "deep" }],
        indexed_lines: 10_000,
        file_size: 100_000,
      }),
    });
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(requests.length).toBe(3);
    const last = requests[2]!;
    // The trailing rerun serves the LAST viewport (row ~5000), not the
    // intermediate ones.
    expect(last.offset).toBeGreaterThan(4000);
    resolvers[2]!({
      View: textView({
        lines: [{ line_index: last.offset, byte_offset: last.offset * 10, text: "x" }],
        indexed_lines: 10_000,
        file_size: 100_000,
      }),
    });
  });

  it("a superseded fetch's landing never paints; the newer attach wins", async () => {
    const resolvers: Array<(r: QueryResult) => void> = [];
    const controller = createFilePreviewController({
      source: "quick-view",
      query: () => new Promise((resolve) => resolvers.push(resolve)),
    });
    const first = controller.attach();
    // Let A's fetch actually go out, then supersede it with B.
    await Promise.resolve();
    await Promise.resolve();
    expect(resolvers.length).toBe(1);
    const second = controller.attach();
    // A lands AFTER being superseded — the generation guard drops it, and
    // the serialized chain only then issues B's fetch.
    resolvers[0]!({
      View: textView({
        path: "/a.txt",
        lines: [{ line_index: 0, byte_offset: 0, text: "A" }],
        indexed_lines: 1,
      }),
    });
    await first;
    expect(controller.snapshot().path, "stale A must not paint").not.toBe("/a.txt");
    await Promise.resolve();
    await Promise.resolve();
    expect(resolvers.length).toBe(2);
    resolvers[1]!({
      View: textView({
        path: "/b.txt",
        lines: [{ line_index: 0, byte_offset: 0, text: "B" }],
        indexed_lines: 1,
      }),
    });
    await second;
    expect(controller.snapshot().path).toBe("/b.txt");
    expect(controller.snapshot().textRows?.[0]?.segments[0]?.text).toBe("B");
  });

  it("coalesces debounced reload bursts into one attach", async () => {
    vi.useFakeTimers();
    try {
      let queries = 0;
      const controller = createFilePreviewController({
        source: "quick-view",
        query: () => {
          queries += 1;
          return Promise.resolve({
            View: textView({
              lines: [{ line_index: 0, byte_offset: 0, text: "x" }],
              indexed_lines: 1,
            }),
          });
        },
      });
      for (let i = 0; i < 12; i++) {
        controller.attachDebounced();
        await vi.advanceTimersByTimeAsync(30);
      }
      await vi.advanceTimersByTimeAsync(PREVIEW_RELOAD_DEBOUNCE_MS + 10);
      expect(queries).toBe(1);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("viewer_search_controller", () => {
  it("restarts an unchanged needle when Regex is enabled and targets the Quick View session", async () => {
    const execute = vi.fn();
    const controller = createFilePreviewController({
      source: "quick-view",
      execute,
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "target" }],
          indexed_lines: 1,
          search: searchState({ phase: "found" }),
        }),
      }),
    });
    await controller.attach();
    controller.setSearchDraft("target");
    controller.setRegex(true);
    await activatePreviewSearch(controller, "next");
    expect(execute).toHaveBeenCalledExactlyOnceWith("view.search", {
      target: "quick-view", needle: "target", match_case: false, regex: true,
    });
    await controller.requestMode("hex");
    expect(execute).toHaveBeenLastCalledWith("view.set_mode", { mode: "hex", target: "quick-view" });
    expect(controller.snapshot().modeExplicit).toBe(true);
    controller.dispose();
  });

  it("routes typed search commands to its surface and polls only until settlement", async () => {
    vi.useFakeTimers();
    try {
      const commands: Array<{ id: string; args: unknown }> = [];
      let queries = 0;
      const controller = createFilePreviewController({
        source: "view",
        execute: async (id, args) => {
          commands.push({ id, args });
        },
        query: async () => {
          queries += 1;
          const phase = queries === 1 ? null : queries === 2 ? "searching" : "found";
          return {
            View: textView({
              lines: [{ line_index: 0, byte_offset: 0, text: "target" }],
              indexed_lines: 1,
              search: phase == null ? null : searchState({ phase }),
            }),
          };
        },
        pollMs: 25,
      });
      await controller.attach();
      controller.setSearchDraft("target");
      controller.setMatchCase(true);
      await controller.startSearch();
      expect(commands).toEqual([
        {
          id: "view.search",
          args: { target: "view", needle: "target", match_case: true },
        },
      ]);
      expect(controller.snapshot().search?.phase).toBe("searching");

      await vi.advanceTimersByTimeAsync(25);
      expect(controller.snapshot().search?.phase).toBe("found");
      expect(queries).toBe(3);
      await vi.advanceTimersByTimeAsync(250);
      expect(queries, "settled search must not keep polling").toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops after one rejected poll and retains the last good rows with a typed error", async () => {
    vi.useFakeTimers();
    try {
      let queries = 0;
      const controller = createFilePreviewController({
        source: "view",
        execute: async () => {},
        query: async () => {
          queries += 1;
          if (queries >= 3) {
            throw { kind: "Vfs", reason: "provider stayed unavailable" };
          }
          return {
            View: textView({
              lines: [{ line_index: 0, byte_offset: 0, text: queries === 1 ? "base" : "last good" }],
              indexed_lines: 1,
              search: queries === 2 ? searchState({ phase: "searching" }) : null,
            }),
          };
        },
        pollMs: 25,
      });
      await controller.attach();
      controller.setSearchDraft("target");
      await controller.startSearch();
      await vi.advanceTimersByTimeAsync(25);

      const failed = controller.snapshot();
      expect(failed.search?.phase).toBe("failed");
      expect(failed.searchError).toBe("provider stayed unavailable");
      expect(failed.searchErrorKind).toBe("Vfs");
      expect(failed.textRows?.[0]?.segments[0]?.text).toBe("last good");
      await vi.advanceTimersByTimeAsync(250);
      expect(queries, "a rejected poll must not reschedule itself").toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops a stale search query and lets only the replacement generation paint", async () => {
    const searchResolvers: Array<(result: QueryResult) => void> = [];
    let queries = 0;
    const controller = createFilePreviewController({
      source: "quick-view",
      execute: async () => {},
      query: async () => {
        queries += 1;
        if (queries === 1) {
          return {
            View: textView({
              path: "/base.txt",
              lines: [{ line_index: 0, byte_offset: 0, text: "base" }],
              indexed_lines: 1,
            }),
          };
        }
        return new Promise((resolve) => searchResolvers.push(resolve));
      },
    });
    await controller.attach();
    controller.setSearchDraft("old");
    const oldSearch = controller.startSearch();
    await Promise.resolve();
    await Promise.resolve();
    controller.setSearchDraft("new");
    const newSearch = controller.startSearch();
    searchResolvers[0]!({
      View: textView({
        path: "/base.txt",
        lines: [{ line_index: 0, byte_offset: 0, text: "OLD" }],
        indexed_lines: 1,
        search: searchState({ criteria: { needle: "old", match_case: false }, phase: "found" }),
      }),
    });
    await oldSearch;
    expect(controller.snapshot().textRows?.[0]?.segments[0]?.text).toBe("base");
    await Promise.resolve();
    await Promise.resolve();
    searchResolvers[1]!({
      View: textView({
        path: "/base.txt",
        lines: [{ line_index: 0, byte_offset: 0, text: "NEW" }],
        indexed_lines: 1,
        search: searchState({ criteria: { needle: "new", match_case: false }, phase: "found" }),
      }),
    });
    await newSearch;
    expect(controller.snapshot().textRows?.[0]?.segments[0]?.text).toBe("NEW");
    expect(controller.snapshot().search?.criteria.needle).toBe("new");
  });

  it("accepts a reset navigation revision after a same-path quick-view session replacement", async () => {
    vi.useFakeTimers();
    try {
      const offsets: number[] = [];
      let revision = 7;
      const controller = createFilePreviewController({
        source: "quick-view",
        debounceMs: 25,
        query: async (query) => {
          const request = typeof query === "object" && "QuickView" in query ? query.QuickView : null;
          offsets.push(request!.offset);
          const atTarget = request!.offset > 0;
          return {
            View: textView({
              lines: [{ line_index: atTarget ? 500 : 0, byte_offset: atTarget ? 5000 : 0, text: "line" }],
              indexed_lines: 1_000,
              navigation: { revision, target_line: 500 },
            }),
          };
        },
      });
      await controller.attach();
      expect(offsets).toEqual([0, 450]);
      expect(controller.takePendingScroll()).toEqual({ revision: 7, line: 500 });
      expect(controller.takePendingScroll()).toBeNull();

      controller.ensureWindow({ heightPx: 200, scrollTopPx: 450 * 20, rowHeightPx: 20 });
      await Promise.resolve();
      await Promise.resolve();
      expect(controller.takePendingScroll(), "same revision must never scroll twice").toBeNull();

      revision = 1;
      controller.attachDebounced();
      await vi.advanceTimersByTimeAsync(25);
      expect(offsets).toEqual([0, 450, 0, 450]);
      expect(controller.takePendingScroll()).toEqual({ revision: 1, line: 500 });
      expect(controller.takePendingScroll(), "replacement revision must still scroll once").toBeNull();
      controller.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not replay a consumed F3 navigation after a direct mode-refresh attach", async () => {
    const offsets: number[] = [];
    const controller = createFilePreviewController({
      source: "view",
      query: async (query) => {
        const request = typeof query === "object" && "View" in query ? query.View : null;
        offsets.push(request!.offset);
        const atTarget = request!.offset > 0;
        return {
          View: textView({
            lines: [{ line_index: atTarget ? 500 : 0, byte_offset: atTarget ? 5000 : 0, text: "line" }],
            indexed_lines: 1_000,
            navigation: { revision: 7, target_line: 500 },
          }),
        };
      },
    });
    await controller.attach();
    expect(controller.takePendingScroll()).toEqual({ revision: 7, line: 500 });

    controller.ensureWindow({ heightPx: 200, scrollTopPx: 450 * 20, rowHeightPx: 20 });
    await Promise.resolve();
    await Promise.resolve();
    expect(controller.takePendingScroll()).toBeNull();

    await controller.attach();
    expect(offsets).toEqual([0, 450, 0]);
    expect(controller.takePendingScroll(), "mode refresh must not replay revision 7").toBeNull();
  });

  it("drops an unconsumed scroll target when a replacement search starts", async () => {
    let searching = false;
    const controller = createFilePreviewController({
      source: "view",
      execute: async () => {
        searching = true;
      },
      query: async (query) => {
        const request = typeof query === "object" && "View" in query ? query.View : null;
        return {
          View: textView({
            lines: [{ line_index: request!.offset > 0 ? 500 : 0, byte_offset: 0, text: "line" }],
            indexed_lines: 1_000,
            navigation: searching ? null : { revision: 7, target_line: 500 },
            search: searching ? searchState({ phase: "found" }) : null,
          }),
        };
      },
    });
    await controller.attach();
    controller.setSearchDraft("replacement");
    await controller.startSearch();
    expect(controller.takePendingScroll(), "the old generation must not scroll after replacement").toBeNull();
  });

  it("converts UTF-8 byte spans to exact JavaScript indices and marks active separately", () => {
    const text = "é猫 target target";
    const prefixBytes = new TextEncoder().encode("é猫 ").length;
    const needleBytes = new TextEncoder().encode("target").length;
    const secondStart = new TextEncoder().encode("é猫 target ").length;
    const rows = segmentWindowLines(
      [{ line_index: 4, byte_offset: 20, text }],
      [],
      [
        {
          line_index: 4,
          byte_start: prefixBytes,
          byte_end: prefixBytes + needleBytes,
          active: true,
        },
        {
          line_index: 4,
          byte_start: secondStart,
          byte_end: secondStart + needleBytes,
          active: false,
        },
      ],
    );
    expect(rows[0]!.segments).toEqual([
      { text: "é猫 ", kind: "plain" },
      { text: "target", kind: "plain", match: "active" },
      { text: " ", kind: "plain" },
      { text: "target", kind: "plain", match: "match" },
    ]);
    expect(rows[0]!.segments.map((segment) => segment.text).join("")).toBe(text);
  });

  it("quick-view retarget retains its draft choices, clears results, and never auto-scans", async () => {
    const commands: string[] = [];
    let path = "/a.txt";
    const controller = createFilePreviewController({
      source: "quick-view",
      execute: async (id) => {
        commands.push(id);
      },
      query: async () => ({
        View: textView({
          path,
          lines: [{ line_index: 0, byte_offset: 0, text: path }],
          indexed_lines: 1,
          search: path === "/a.txt" ? searchState({ phase: "found" }) : null,
        }),
      }),
    });
    controller.setSearchDraft("kept draft");
    controller.setMatchCase(true);
    await controller.attach();
    expect(controller.snapshot().search?.phase).toBe("found");
    path = "/b.txt";
    await controller.attach();
    expect(controller.snapshot().path).toBe("/b.txt");
    expect(controller.snapshot().searchDraft).toBe("kept draft");
    expect(controller.snapshot().matchCase).toBe(true);
    expect(controller.snapshot().search).toBeNull();
    expect(commands, "retarget must not start a new scan").toEqual([]);
  });

  it("clears landed search state and baked marks as soon as a debounced retarget arrives", async () => {
    vi.useFakeTimers();
    try {
      const controller = createFilePreviewController({
        source: "quick-view",
        query: async () => ({
          View: textView({
            lines: [{ line_index: 0, byte_offset: 0, text: "target" }],
            indexed_lines: 1,
            match_spans: [{ line_index: 0, byte_start: 0, byte_end: 6, active: true }],
            search: searchState({ phase: "found" }),
          }),
        }),
      });
      controller.setSearchDraft("kept draft");
      controller.setMatchCase(true);
      await controller.attach();
      expect(controller.snapshot().textRows?.[0]?.segments[0]?.match).toBe("active");

      controller.attachDebounced();
      const snap = controller.snapshot();
      expect(snap.search).toBeNull();
      expect(snap.textRows?.[0]?.segments.every((segment) => segment.match == null)).toBe(true);
      expect(snap.searchDraft).toBe("kept draft");
      expect(snap.matchCase).toBe(true);
      controller.dispose();
    } finally {
      vi.useRealTimers();
    }
  });

  it("retains unmarked rows when a replacement attach fails", async () => {
    let failReplacement = false;
    const controller = createFilePreviewController({
      source: "quick-view",
      query: async () => {
        if (failReplacement) {
          throw { kind: "Vfs", reason: "replacement unavailable" };
        }
        return {
          View: textView({
            lines: [{ line_index: 0, byte_offset: 0, text: "target" }],
            indexed_lines: 1,
            match_spans: [{ line_index: 0, byte_start: 0, byte_end: 6, active: true }],
            search: searchState({ phase: "found" }),
          }),
        };
      },
    });
    controller.setSearchDraft("kept draft");
    controller.setMatchCase(true);
    await controller.attach();
    failReplacement = true;
    await controller.attach();

    const snap = controller.snapshot();
    expect(snap.error).toBe("replacement unavailable");
    expect(snap.search).toBeNull();
    expect(snap.textRows?.[0]?.segments.map((segment) => segment.text).join("")).toBe("target");
    expect(snap.textRows?.[0]?.segments.every((segment) => segment.match == null)).toBe(true);
    expect(snap.searchDraft).toBe("kept draft");
    expect(snap.matchCase).toBe(true);
  });

  it("shows no lines of the previous file on an online-only one", async () => {
    let onlineOnly = false;
    const controller = createFilePreviewController({
      source: "quick-view",
      query: async () => {
        if (onlineOnly) throw { kind: "OnlineOnly", reason: "This file is online only." };
        return {
          View: textView({
            lines: [{ line_index: 0, byte_offset: 0, text: "previous file" }],
            indexed_lines: 1,
          }),
        };
      },
    });
    await controller.attach();
    onlineOnly = true;
    await controller.attach();

    const snap = controller.snapshot();
    expect(snap.error).toBe("This file is online only.");
    expect(snap.textRows ?? []).toEqual([]);
    expect(snap.path).toBeNull();
  });

  it("stops search polling as soon as a debounced quick-view retarget arrives", async () => {
    vi.useFakeTimers();
    try {
      let queries = 0;
      const controller = createFilePreviewController({
        source: "quick-view",
        execute: async () => {},
        query: async () => {
          queries += 1;
          return {
            View: textView({
              lines: [{ line_index: 0, byte_offset: 0, text: "line" }],
              indexed_lines: 1,
              search: queries > 1 ? searchState({ phase: "searching" }) : null,
            }),
          };
        },
        debounceMs: 120,
        pollMs: 80,
      });
      await controller.attach();
      controller.setSearchDraft("target");
      await controller.startSearch();
      expect(queries).toBe(2);
      controller.attachDebounced();
      await vi.advanceTimersByTimeAsync(100);
      expect(queries, "retarget must cancel the old file's poll immediately").toBe(2);
      await vi.advanceTimersByTimeAsync(20);
      expect(queries, "only the debounced replacement attach may query").toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("quick-view retarget to a non-file keeps its draft choices without scanning", async () => {
    let missing = false;
    const commands: string[] = [];
    const controller = createFilePreviewController({
      source: "quick-view",
      execute: async (id) => {
        commands.push(id);
      },
      query: async () => {
        if (missing) throw { kind: "NoViewerSession", reason: "directory" };
        return {
          View: textView({
            path: "/a.txt",
            lines: [{ line_index: 0, byte_offset: 0, text: "a" }],
            indexed_lines: 1,
          }),
        };
      },
    });
    controller.setSearchDraft("kept draft");
    controller.setMatchCase(true);
    await controller.attach();
    missing = true;
    await controller.attach();
    expect(controller.snapshot().missing).toBe(true);
    expect(controller.snapshot().searchDraft).toBe("kept draft");
    expect(controller.snapshot().matchCase).toBe(true);
    expect(commands).toEqual([]);
  });

  it("keeps the last good rows when a typed search failure settles", async () => {
    let failed = false;
    const controller = createFilePreviewController({
      source: "view",
      execute: async () => {
        failed = true;
      },
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "still visible" }],
          indexed_lines: 1,
          search: failed
            ? searchState({
                phase: "failed",
                failure: { kind: "Vfs", reason: "provider went away", target: "/f", action: null },
              })
            : null,
        }),
      }),
    });
    await controller.attach();
    controller.setSearchDraft("target");
    await controller.startSearch();
    const snap = controller.snapshot();
    expect(snap.textRows?.[0]?.segments[0]?.text).toBe("still visible");
    expect(snap.search?.phase).toBe("failed");
    expect(snap.searchError).toBe("provider went away");
    expect(snap.searchErrorKind).toBe("Vfs");
  });
});

describe("viewer_search_renderer", () => {
  it("starts a replacement search from either direction when draft criteria changed", async () => {
    const commands: Array<{ id: string; args: unknown }> = [];
    const controller = createFilePreviewController({
      source: "view",
      execute: async (id, args) => {
        commands.push({ id, args });
      },
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "old" }],
          indexed_lines: 1,
          search: searchState({
            phase: "found",
            criteria: { needle: "old", match_case: false },
          }),
        }),
      }),
    });
    controller.setSearchDraft("old");
    await controller.attach();
    await activatePreviewSearch(controller, "next");

    controller.setSearchDraft("new");
    await activatePreviewSearch(controller, "previous");
    controller.setSearchDraft("old");
    controller.setMatchCase(true);
    await activatePreviewSearch(controller, "next");

    expect(commands).toEqual([
      { id: "view.search_next", args: { target: "view", wrap: true } },
      { id: "view.search", args: { target: "view", needle: "new", match_case: false } },
      { id: "view.search", args: { target: "view", needle: "old", match_case: true } },
    ]);
  });

  it("accepts only positive one-based integer goto values", () => {
    expect(parseGotoLine("1")).toEqual({ line: 1 });
    expect(parseGotoLine("42")).toEqual({ line: 42 });
    expect(parseGotoLine("0")).toEqual({ error: "Enter a positive whole line number." });
    expect(parseGotoLine("-2")).toEqual({ error: "Enter a positive whole line number." });
    expect(parseGotoLine("1.5")).toEqual({ error: "Enter a positive whole line number." });
    expect(parseGotoLine("  ")).toEqual({ error: "Enter a positive whole line number." });
  });

  it("shows the requested wrap value immediately while its write is pending", async () => {
    let stored = false;
    let finishWrite: (() => void) | undefined;
    const controller = createFilePreviewController({
      source: "view",
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "line" }],
          indexed_lines: 1,
        }),
      }),
      settings: {
        readWrap: async () => stored,
        updateWrap: (value) =>
          new Promise<void>((resolve) => {
            finishWrite = () => {
              stored = value;
              resolve();
            };
          }),
      },
    });
    const saving = controller.setWrapPersisted(true);

    expect(controller.snapshot().wrap).toBe(true);
    expect(controller.snapshot().wrapSaving).toBe(true);
    expect(controller.snapshot().wrapError).toBeNull();

    finishWrite?.();
    await saving;
    expect(controller.snapshot().wrap).toBe(true);
    expect(controller.snapshot().wrapSaving).toBe(false);
  });

  it("settles optimistic wrap to the store's normalized readback", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "line" }],
          indexed_lines: 1,
        }),
      }),
      settings: {
        readWrap: async () => false,
        updateWrap: async () => {},
      },
    });

    await controller.setWrapPersisted(true);

    expect(controller.snapshot().wrap, "stored normalization must win").toBe(false);
    expect(controller.snapshot().wrapSaving).toBe(false);
    expect(controller.snapshot().wrapError).toBeNull();
  });

  it("reverts optimistic wrap and surfaces the typed refusal", async () => {
    let refuseWrite: (() => void) | undefined;
    const controller = createFilePreviewController({
      source: "view",
      query: async () => ({
        View: textView({
          lines: [{ line_index: 0, byte_offset: 0, text: "line" }],
          indexed_lines: 1,
        }),
      }),
      settings: {
        readWrap: async () => true,
        updateWrap: () =>
          new Promise<void>((_resolve, reject) => {
            refuseWrite = () => reject({ kind: "SettingsIo", reason: "settings file is read-only" });
          }),
      },
    });
    controller.setWrap(true);
    const saving = controller.setWrapPersisted(false);

    expect(controller.snapshot().wrap).toBe(false);
    expect(controller.snapshot().wrapSaving).toBe(true);

    refuseWrite?.();
    await saving;
    expect(controller.snapshot().wrap).toBe(true);
    expect(controller.snapshot().wrapSaving).toBe(false);
    expect(controller.snapshot().wrapError).toBe("settings file is read-only");
    expect(controller.snapshot().wrapErrorKind).toBe("SettingsIo");
    expect(controller.snapshot().errorKind).toBeNull();
  });
});

describe("review remediation coverage", () => {
  it("maps an over-cap image to a too-large-capable snapshot (image honesty)", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () =>
        Promise.resolve({
          View: {
            path: "/big.png",
            mode: "image",
            encoding: null,
            file_size: 9_000_000,
            payload: {
              Image: { format: "png", width: 8000, height: 6000, preview: null },
            },
          },
        }),
    });
    await controller.attach();
    const snap = controller.snapshot();
    expect(snap.imageInfo?.preview ?? null).toBeNull();
    expect(snap.imageInfo?.width).toBe(8000);
    expect(snap.totalRows).toBe(0);
  });

  it("surfaces a typed non-missing error honestly (kind + reason)", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () =>
        Promise.reject(
          Object.assign(new Error("read denied — check permissions"), {
            api: { kind: "Vfs", reason: "read denied", target: "/f", action: "check permissions" },
          }),
        ),
    });
    await controller.attach();
    const snap = controller.snapshot();
    expect(snap.error).toBe("read denied");
    expect(snap.errorKind).toBe("Vfs");
    expect(snap.missing).toBe(false);
  });

  it("an error is recoverable by scrolling (F8): the next ensureWindow refetches", async () => {
    let calls = 0;
    const controller = createFilePreviewController({
      source: "view",
      query: () => {
        calls += 1;
        if (calls === 1) return Promise.reject(new Error("transient"));
        return Promise.resolve({
          View: textView({
            lines: [{ line_index: 0, byte_offset: 0, text: "recovered" }],
            indexed_lines: 50,
          }),
        });
      },
    });
    await controller.attach();
    expect(controller.snapshot().error).toBe("transient");
    controller.ensureWindow({ heightPx: 200, scrollTopPx: 0, rowHeightPx: 20 });
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));
    expect(controller.snapshot().error).toBeNull();
    expect(controller.snapshot().textRows?.[0]?.segments[0]?.text).toBe("recovered");
  });

  it("a persistent failure never loops: one query per real viewport move (re-review F8)", async () => {
    // Mirrors the real component: every commit notification synchronously
    // re-enters ensureWindow with the current viewport, exactly like the
    // repaint effect does. Before the fix, the error commit reset the held
    // window, so this re-entry saw needsRefetch === true and the enqueue
    // loop refetched the same failing window forever (one query per
    // microtask turn, bounded only by unmount).
    let calls = 0;
    const controller = createFilePreviewController({
      source: "view",
      query: () => {
        calls += 1;
        if (calls === 1) {
          return Promise.resolve({
            View: textView({
              lines: [{ line_index: 0, byte_offset: 0, text: "loaded" }],
              indexed_lines: 10_000,
              file_size: 100_000,
            }),
          });
        }
        return Promise.reject(new Error("mount dropped"));
      },
    });
    let viewport = { heightPx: 220, scrollTopPx: 0, rowHeightPx: 22 };
    await controller.attach();
    expect(controller.snapshot().textRows).not.toBeNull();
    // Subscribe once content is up — the scroller (and thus the repaint
    // effect's ensureWindow) only exists after the first window renders.
    controller.subscribe(() => controller.ensureWindow(viewport));

    // Scroll into failing territory and give the loop plenty of turns.
    viewport = { heightPx: 220, scrollTopPx: 50_000, rowHeightPx: 22 };
    controller.ensureWindow(viewport);
    for (let round = 0; round < 40; round++) {
      await new Promise((r) => setTimeout(r, 0));
    }
    expect(calls, "a persistent failure must cost one query, not a loop").toBe(2);
    // The error overlays the still-held window instead of blanking it.
    const snap = controller.snapshot();
    expect(snap.error).toBe("mount dropped");
    expect(snap.textRows?.[0]?.segments[0]?.text).toBe("loaded");
    expect(snap.held).not.toBeNull();

    // A REAL further scroll (a different window) retries exactly once more…
    viewport = { heightPx: 220, scrollTopPx: 80_000, rowHeightPx: 22 };
    controller.ensureWindow(viewport);
    for (let round = 0; round < 10; round++) {
      await new Promise((r) => setTimeout(r, 0));
    }
    expect(calls).toBe(3);

    // …and a fresh attach (cursor move) clears the guard and queries again
    // (its own reload plus the viewport re-entry — a couple of queries, each
    // failing once), then goes quiescent instead of looping.
    await controller.attach();
    for (let round = 0; round < 10; round++) {
      await new Promise((r) => setTimeout(r, 0));
    }
    const settled = calls;
    expect(settled).toBeGreaterThanOrEqual(4);
    expect(settled).toBeLessThanOrEqual(6);
    for (let round = 0; round < 40; round++) {
      await new Promise((r) => setTimeout(r, 0));
    }
    expect(calls, "must be quiescent once the attach settles").toBe(settled);
  });

  it("never runs two fetches concurrently, even across attach and scroll (F5)", async () => {
    let inFlight = 0;
    let maxInFlight = 0;
    const resolvers: Array<(r: QueryResult) => void> = [];
    const controller = createFilePreviewController({
      source: "view",
      query: () => {
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        return new Promise((resolve) =>
          resolvers.push((r) => {
            inFlight -= 1;
            resolve(r);
          }),
        );
      },
    });
    const landing = (line: number) => ({
      View: textView({
        lines: [{ line_index: line, byte_offset: line * 10, text: `l${line}` }],
        indexed_lines: 10_000,
        file_size: 100_000,
      }),
    });

    const first = controller.attach();
    await Promise.resolve();
    await Promise.resolve();
    resolvers[0]!(landing(0));
    await first;

    // Deep scroll starts a fetch; while it is in flight, a new attach
    // supersedes it, and a further scroll arrives. The old race let the
    // attach fetch overlap the pump fetch.
    controller.ensureWindow({ heightPx: 220, scrollTopPx: 50_000, rowHeightPx: 22 });
    const second = controller.attach();
    controller.ensureWindow({ heightPx: 220, scrollTopPx: 80_000, rowHeightPx: 22 });
    // Drain whatever lands, in order: after each macrotask flush, resolve
    // the newest issued fetch until the chain runs dry.
    let resolved = 1;
    for (let round = 0; round < 20; round++) {
      await new Promise((r) => setTimeout(r, 0));
      if (resolved < resolvers.length) {
        resolvers[resolved]!(landing(resolved));
        resolved += 1;
      }
    }
    await second;
    expect(maxInFlight, "the chain must keep fetches strictly serial").toBe(1);
  });
});


describe("encrypted Quick View", () => {
  const archive = "/locked.zip";
  const required = new CoreError({ kind: { archive_password_required: { archive, method: "ZipAes", scope: "Members" } }, reason: "Password required" });
  const view = (path: string) => ({ View: textView({ path, lines: [], indexed_lines: 200, exhausted: true }) });

  it("retries the same bounded Quick View request once after unlocking", async () => {
    const execute = vi.fn().mockResolvedValue(null);
    const gate = archivePasswordGate(execute);
    const query = vi.fn().mockRejectedValueOnce(required).mockResolvedValue(view(`${archive}/member.txt`));
    const controller = createFilePreviewController({ source: "quick-view", query, withArchivePassword: gate.run });
    const attach = controller.attach();
    await vi.waitFor(() => expect(gate.prompt()?.archive).toBe(archive));
    await gate.prompt()!.answer("Retry", "quick-view-fixture");
    await attach;
    expect(execute).toHaveBeenCalledWith("archive.unlock", { archive, password: "quick-view-fixture" });
    expect(query).toHaveBeenCalledTimes(2);
    expect(query.mock.calls[0]).toEqual(query.mock.calls[1]);
    expect(controller.snapshot().path).toBe(`${archive}/member.txt`);
    controller.dispose();
  });

  it("clears the prompt and retry when Quick View follows the next cursor target", async () => {
    const execute = vi.fn().mockResolvedValue(null);
    const gate = archivePasswordGate(execute);
    const query = vi.fn().mockRejectedValueOnce(required).mockResolvedValue(view("/next.txt"));
    const controller = createFilePreviewController({ source: "quick-view", query, withArchivePassword: gate.run, debounceMs: 1 });
    const attach = controller.attach();
    await vi.waitFor(() => expect(gate.prompt()?.archive).toBe(archive));
    const expiredPrompt = gate.prompt()!;
    controller.attachDebounced();
    expect(gate.prompt()).toBeNull();
    await expiredPrompt.answer("Retry", "quick-view-fixture");
    await attach;
    await vi.waitFor(() => expect(controller.snapshot().path).toBe("/next.txt"));
    expect(execute).not.toHaveBeenCalled();
    expect(query).toHaveBeenCalledTimes(2);
    controller.dispose();
  });

  it("does not ask again on a viewport change after cancelling the same target", async () => {
    const gate = archivePasswordGate(vi.fn());
    const query = vi.fn().mockResolvedValueOnce(view("/previous.txt")).mockRejectedValue(required);
    const controller = createFilePreviewController({ source: "quick-view", query, withArchivePassword: gate.run });
    await controller.attach();
    const attach = controller.attach();
    await vi.waitFor(() => expect(gate.prompt()?.archive).toBe(archive));
    await gate.prompt()!.answer("Cancel");
    await attach;
    controller.ensureWindow({ scrollTopPx: 1900, heightPx: 100, rowHeightPx: 10 });
    await Promise.resolve();
    expect(gate.prompt()).toBeNull();
    expect(query).toHaveBeenCalledTimes(2);
    controller.dispose();
  });
});
