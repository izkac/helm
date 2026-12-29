import { expect, it } from "vitest";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { PaneChromeSnapshot, QueryResult, WindowResult } from "../generated/api";
import { fetchPanelProjection } from "./paneChromeController";
import { createFilePanelSortOrchestrator, type PanelProjection } from "./filePanelSortOrchestrator";

const chrome = (source_id: number) => ({ source_id, path: `/folder-${source_id}`, breadcrumbs: [], provider_kind: "Virtual", provider_label: "Fixture", sort_key: "Name", sort_direction: "Asc" } as PaneChromeSnapshot);
const window = (source_id: number) => ({ source_id, complete: true, rows: [], total: 0, generation: 1, cursor_index: 0, enumeration_phase: "Complete", listing_error: null } as WindowResult);

it("phase5 navigation cannot pair a new source window with an old breadcrumb", async () => {
  let resolveChrome!: (value: QueryResult) => void;
  const publications: PanelProjection[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: async q => typeof q !== "string" && "PaneChrome" in q
      ? new Promise(resolve => { resolveChrome = resolve; }) : { Window: window(2) },
    commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => chrome(1), window: () => window(1),
    publish: p => publications.push(p), fail: e => { throw new Error(e); },
  });
  const pending = orchestrator.fetchWindow({ offset: 0, len: 20 });
  await Promise.resolve(); await Promise.resolve();
  expect(publications).toEqual([]);
  resolveChrome({ PaneChrome: chrome(2) });
  await pending;
  expect(publications).toHaveLength(1);
  expect(publications[0]!.chrome.path).toBe("/folder-2");
  expect(publications[0]!.window.source_id).toBe(2);
});

it("phase5 full projection retries when navigation lands between the two queries", async () => {
  let chromeReads = 0;
  const p = await fetchPanelProjection(async q => typeof q !== "string" && "PaneChrome" in q
    ? { PaneChrome: chrome(++chromeReads === 1 ? 1 : 2) } : { Window: window(2) }, 1, { offset: 0, len: 20 });
  expect(p.chrome.path).toBe("/folder-2");
  expect(chromeReads).toBe(2);
});

it("phase5 same-source streaming keeps the single window query", async () => {
  let queries = 0;
  const publications: PanelProjection[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: async () => { queries++; return { Window: window(1) }; },
    commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => chrome(1), window: () => window(1), publish: p => publications.push(p), fail: e => { throw new Error(e); },
  });
  await orchestrator.fetchWindow({ offset: 0, len: 20 });
  expect(queries).toBe(1); expect(publications).toHaveLength(1);
});

it("phase5 continually changing sources have a bounded retry budget", async () => {
  let reads = 0;
  await expect(fetchPanelProjection(async q => {
    reads++;
    return typeof q !== "string" && "PaneChrome" in q ? { PaneChrome: chrome(1) } : { Window: window(2) };
  }, 1, { offset: 0, len: 20 })).rejects.toThrow("Folder changed");
  expect(reads).toBe(6);
});

it("does not launch a second full projection when fetchWindow races an in-flight fetch", async () => {
  let chromeQueries = 0;
  let releaseChrome!: (value: QueryResult) => void;
  let releaseWindow!: (value: QueryResult) => void;
  const publications: PanelProjection[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: (q) => {
      if (typeof q !== "string" && "PaneChrome" in q) {
        chromeQueries += 1;
        return new Promise((resolve) => { releaseChrome = resolve; });
      }
      if (chromeQueries === 1 && typeof q !== "string" && "ListWindow" in q && q.ListWindow.len === 20) {
        return new Promise((resolve) => { releaseWindow = resolve; });
      }
      return Promise.resolve({ Window: window(2) });
    },
    commandGateway: new CoreCommandGateway(async () => null),
    pane: () => "left",
    tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => publications.at(-1)?.chrome ?? chrome(1),
    window: () => publications.at(-1)?.window ?? window(1),
    publish: (p) => publications.push(p),
    fail: (e) => { throw new Error(e); },
  });

  const full = orchestrator.fetch({ offset: 0, len: 20 });
  const racing = orchestrator.fetchWindow({ offset: 0, len: 100 });
  await racing;
  expect(chromeQueries).toBe(1);
  releaseChrome({ PaneChrome: chrome(2) });
  releaseWindow({ Window: window(2) });
  await full;
  expect(chromeQueries).toBe(1);
  expect(publications).toHaveLength(1);
});

it("uses a zero-row projection when a source transition lands mid-initial-read", async () => {
  const listLens: number[] = [];
  const readingWindow: WindowResult = {
    ...window(2),
    complete: false,
    enumeration_phase: "Streaming",
    initial_read_count: 1024,
  };
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: async (q) => {
      if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome(2) };
      if (typeof q !== "string" && "ListWindow" in q) {
        listLens.push(q.ListWindow.len);
        return { Window: readingWindow };
      }
      throw new Error("unexpected query");
    },
    commandGateway: new CoreCommandGateway(async () => null),
    pane: () => "left",
    tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => chrome(1),
    window: () => window(1),
    publish: () => {},
    fail: (e) => { throw new Error(e); },
  });
  await orchestrator.fetchWindow({ offset: 0, len: 100 });
  expect(listLens).toEqual([100, 0]);
});

it("defers chromeIdentity reconciliation while a source-transition projection is in flight", async () => {
  let chromeQueries = 0;
  let releaseChrome!: (value: QueryResult) => void;
  let releaseWindow!: (value: QueryResult) => void;
  const publications: PanelProjection[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: (q) => {
      if (typeof q !== "string" && "PaneChrome" in q) {
        chromeQueries += 1;
        return new Promise((resolve) => { releaseChrome = resolve; });
      }
      if (chromeQueries === 1 && typeof q !== "string" && "ListWindow" in q) {
        return new Promise((resolve) => { releaseWindow = resolve; });
      }
      return Promise.resolve({ Window: window(2) });
    },
    commandGateway: new CoreCommandGateway(async () => null),
    pane: () => "left",
    tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => chrome(1),
    window: () => window(1),
    publish: (p) => publications.push(p),
    fail: (e) => { throw new Error(e); },
  });

  const transition = orchestrator.fetchWindow({ offset: 0, len: 100 });
  await Promise.resolve();
  await Promise.resolve();
  expect(chromeQueries).toBe(1);

  let reconciled = 0;
  expect(orchestrator.deferIfTransitionInFlight(() => { reconciled += 1; })).toBe(true);
  expect(reconciled).toBe(0);

  releaseChrome({ PaneChrome: chrome(2) });
  releaseWindow({ Window: window(2) });
  await transition;

  expect(publications).toHaveLength(1);
  expect(reconciled).toBe(1);
  expect(orchestrator.deferIfTransitionInFlight(() => {})).toBe(false);
});

/** An orchestrator showing folder 1 whose core answers are given by the test. */
function changing(answers: { chrome: () => Promise<PaneChromeSnapshot>; window: () => Promise<WindowResult> }) {
  const publications: PanelProjection[] = [];
  const errors: string[] = [];
  const orchestrator = createFilePanelSortOrchestrator({
    queryCore: async (q) => typeof q !== "string" && "PaneChrome" in q
      ? { PaneChrome: await answers.chrome() } : { Window: await answers.window() },
    commandGateway: new CoreCommandGateway(async () => null), pane: () => "left", tab: () => 1,
    refreshWorkspace: async () => { throw new Error("unexpected workspace query"); },
    chrome: () => publications.at(-1)?.chrome ?? chrome(1),
    window: () => publications.at(-1)?.window ?? window(1),
    publish: (p) => publications.push(p), fail: (e) => errors.push(e),
  });
  return { orchestrator, publications, errors };
}
const turns = async () => { for (let i = 0; i < 20; i += 1) await Promise.resolve(); };

it("shows the end of a folder read that finished while the folder was being opened", async () => {
  const reading: WindowResult = { ...window(2), complete: false, enumeration_phase: "Streaming", initial_read_count: 1024 };
  let state = reading;
  let releaseChrome!: (value: PaneChromeSnapshot) => void;
  const { orchestrator, publications } = changing({
    chrome: () => new Promise((resolve) => { releaseChrome = resolve; }),
    window: async () => state,
  });
  const opening = orchestrator.fetch({ offset: 0, len: 20 });
  await turns();
  // The read ends: its refresh gives way to the opening, which read before that.
  state = { ...window(2), generation: 2 };
  await orchestrator.fetchWindow({ offset: 0, len: 20 });
  releaseChrome(chrome(2));
  await opening;
  await turns();
  expect(publications.at(-1)!.window.complete).toBe(true);
});

it("recovers on the next refresh after following a changed folder failed", async () => {
  let broken = true;
  const { orchestrator, publications, errors } = changing({
    chrome: async () => { if (broken) throw new Error("gone for a moment"); return chrome(2); },
    window: async () => window(2),
  });
  await orchestrator.fetchWindow({ offset: 0, len: 20 });
  expect(errors).toEqual(["gone for a moment"]);
  broken = false;
  await orchestrator.fetchWindow({ offset: 0, len: 20 });
  expect(publications.at(-1)!.chrome.source_id).toBe(2);
});

it("still follows a changed folder when a second refresh arrives meanwhile", async () => {
  let releaseChrome!: (value: PaneChromeSnapshot) => void;
  const { orchestrator, publications } = changing({
    chrome: () => new Promise((resolve) => { releaseChrome = resolve; }),
    window: async () => window(2),
  });
  const following = orchestrator.fetchWindow({ offset: 0, len: 20 });
  await turns();
  await orchestrator.fetchWindow({ offset: 0, len: 20 });
  releaseChrome(chrome(2));
  await following;
  expect(publications.map((p) => p.chrome.source_id)).toEqual([2]);
  expect(orchestrator.isSettled()).toBe(true);
});
