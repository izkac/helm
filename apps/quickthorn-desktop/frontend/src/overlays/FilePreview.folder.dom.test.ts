/** @vitest-environment jsdom */
/**
 * UX-28 — Ctrl+Q on a folder shows core's bounded folder summary (counts and
 * total size, with a counting state) instead of "Nothing to preview.", and a
 * later file preview drops it.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type { Query, QueryResult, QuickViewFolderSummary } from "../generated/api";
import { createFilePreviewController, type FilePreviewController } from "./filePreview";
import { FilePreview, folderCountsLabel, folderStateLabel } from "./FilePreview.tsx";
import { QuickView } from "./QuickViewPane.tsx";

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
});

function mount(controller: FilePreviewController): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => FilePreview({ controller, testIdPrefix: "quick-view" }), host);
  disposers.push(() => {
    dispose();
    host.remove();
  });
  return host;
}

function summary(overrides: Partial<QuickViewFolderSummary> = {}): QuickViewFolderSummary {
  return {
    path: "/work/docs",
    files: 12,
    folders: 3,
    total_bytes: 2048,
    state: "complete",
    ...overrides,
  };
}

describe("quick view folder summary (UX-28)", () => {
  it("labels counts, size and progress", () => {
    expect(folderCountsLabel(summary())).toBe("12 files · 3 folders · 2.0 KB");
    expect(folderCountsLabel(summary({ files: 1, folders: 1, total_bytes: 5 }))).toBe(
      "1 file · 1 folder · 5 B",
    );
    expect(folderStateLabel(summary({ state: "counting" }))).toBe("Counting…");
    expect(folderStateLabel(summary())).toBeNull();
  });

  it("shows the summary instead of 'Nothing to preview.' and drops it for a file", async () => {
    let onFolder = true;
    const asked: Query[] = [];
    const controller = createFilePreviewController({
      source: "quick-view",
      query: (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (q === "QuickViewFolder") {
          return Promise.resolve({ QuickViewFolder: summary({ state: "counting" }) });
        }
        if (onFolder) return Promise.reject({ kind: "NoViewerSession", reason: "directory" });
        return Promise.resolve({
          View: {
            path: "/work/a.txt",
            mode: "text",
            encoding: "utf8",
            file_size: 3,
            payload: {
              Text: {
                lines: [{ line_index: 0, byte_offset: 0, text: "abc" }],
                spans: [],
                exhausted: true,
                indexed_lines: 1,
                match_spans: [],
              },
            },
          },
        });
      },
    });
    await controller.attach();
    expect(asked).toContain("QuickViewFolder");

    const host = mount(controller);
    const card = host.querySelector('[data-testid="quick-view-folder-summary"]');
    expect(card).not.toBeNull();
    expect(card!.textContent).toContain("docs");
    expect(card!.textContent).toContain("12 files · 3 folders · 2.0 KB");
    expect(card!.textContent).toContain("Counting…");
    expect(host.querySelector('[data-testid="quick-view-empty"]')).toBeNull();

    onFolder = false;
    await controller.attach();
    expect(controller.snapshot().folder).toBeNull();
    expect(host.querySelector('[data-testid="quick-view-folder-summary"]')).toBeNull();
  });

  it("the F3 viewer never asks for a folder summary", async () => {
    const asked: Query[] = [];
    const controller = createFilePreviewController({
      source: "view",
      query: (q: Query): Promise<QueryResult> => {
        asked.push(q);
        return Promise.reject({ kind: "NoViewerSession", reason: "none" });
      },
    });
    await controller.attach();
    expect(asked).not.toContain("QuickViewFolder");
    expect(controller.snapshot().missing).toBe(true);
    expect(controller.snapshot().folder).toBeNull();
  });

  it("keeps the folder card mounted without flashing Loading… during a refresh", async () => {
    let resolveFolder: ((value: QueryResult) => void) | null = null;
    let first = true;
    const controller = createFilePreviewController({
      source: "quick-view",
      query: (q: Query): Promise<QueryResult> => {
        if (q === "QuickViewFolder") {
          if (first) {
            first = false;
            return Promise.resolve({ QuickViewFolder: summary({ files: 1, total_bytes: 28_000_000 }) });
          }
          return new Promise<QueryResult>((resolve) => {
            resolveFolder = resolve;
          });
        }
        return Promise.reject({ kind: "NoViewerSession", reason: "directory" });
      },
    });
    await controller.attach();
    const host = mount(controller);
    expect(host.querySelector('[data-testid="quick-view-folder-summary"]')).not.toBeNull();

    // Start a refresh while already showing the folder card.
    const pending = controller.attach();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(host.querySelector('[data-testid="quick-view-folder-summary"]')).not.toBeNull();
    expect(host.textContent).not.toContain("Loading…");

    resolveFolder!({ QuickViewFolder: summary({ files: 2, total_bytes: 30_000_000 }) });
    await pending;
    expect(host.querySelector('[data-testid="quick-view-folder-counts"]')?.textContent).toContain(
      "2 files",
    );
  });

  it("stops polling once a folder summary is complete and polls counting folders quietly in place", async () => {
    vi.useFakeTimers();
    try {
      let current = summary({ files: 1, folders: 0, total_bytes: 1024, state: "counting" });
      let viewQueries = 0;
      let folderQueries = 0;
      const controller = createFilePreviewController({
        source: "quick-view",
        query: (q: Query): Promise<QueryResult> => {
          if (q === "QuickViewFolder") {
            folderQueries += 1;
            return Promise.resolve({ QuickViewFolder: { ...current } });
          }
          viewQueries += 1;
          return Promise.reject({ kind: "NoViewerSession", reason: "directory" });
        },
      });

      const host = document.createElement("div");
      document.body.append(host);
      const dispose = render(() => QuickView({ controller }), host);
      disposers.push(() => {
        dispose();
        host.remove();
      });

      // Let mount attach settle.
      await vi.advanceTimersByTimeAsync(10);
      expect(viewQueries).toBe(1);
      expect(folderQueries).toBe(1);
      expect(host.textContent).toContain("Counting…");
      expect(host.textContent).not.toContain("Loading…");

      // Advance while counting: refreshes QuickViewFolder in place without re-querying QuickView or flashing Loading….
      current = summary({ files: 4, folders: 1, total_bytes: 28_000_000, state: "complete" });
      await vi.advanceTimersByTimeAsync(350);
      expect(viewQueries).toBe(1);
      expect(folderQueries).toBe(2);
      expect(host.querySelector('[data-testid="quick-view-folder-counts"]')?.textContent).toContain(
        "4 files",
      );
      expect(host.textContent).not.toContain("Counting…");
      expect(host.textContent).not.toContain("Loading…");

      // Once complete, advancing time further must not poll again.
      await vi.advanceTimersByTimeAsync(3_000);
      expect(viewQueries).toBe(1);
      expect(folderQueries).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops reloading and never flickers when there is nothing to preview", async () => {
    vi.useFakeTimers();
    try {
      let viewQueries = 0;
      let folderQueries = 0;
      const controller = createFilePreviewController({
        source: "quick-view",
        query: (q: Query): Promise<QueryResult> => {
          if (q === "QuickViewFolder") {
            folderQueries += 1;
            return Promise.reject({ kind: "NoViewerSession", reason: "none" });
          }
          viewQueries += 1;
          return Promise.reject({ kind: "NoViewerSession", reason: "none" });
        },
      });

      const host = document.createElement("div");
      document.body.append(host);
      const dispose = render(() => QuickView({ controller }), host);
      disposers.push(() => {
        dispose();
        host.remove();
      });

      await vi.advanceTimersByTimeAsync(10);
      expect(viewQueries).toBe(1);
      expect(folderQueries).toBe(1);
      expect(host.querySelector('[data-testid="quick-view-empty"]')?.textContent).toContain(
        "Nothing to preview.",
      );

      let sawLoading = false;
      const unsubscribe = controller.subscribe(() => {
        if (host.textContent?.includes("Loading…")) sawLoading = true;
      });
      try {
        await vi.advanceTimersByTimeAsync(3_000);
      } finally {
        unsubscribe();
      }

      expect(sawLoading).toBe(false);
      expect(viewQueries).toBe(1);
      expect(folderQueries).toBe(1);
      expect(host.querySelector('[data-testid="quick-view-empty"]')?.textContent).toContain(
        "Nothing to preview.",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshMissing stays silent while still missing and heals cleanly once core arms a preview", async () => {
    let armed = false;
    let notifications = 0;
    const controller = createFilePreviewController({
      source: "quick-view",
      query: (q: Query): Promise<QueryResult> => {
        if (q === "QuickViewFolder") {
          return Promise.reject({ kind: "NoViewerSession", reason: "none" });
        }
        if (!armed) return Promise.reject({ kind: "NoViewerSession", reason: "none" });
        return Promise.resolve({
          View: {
            path: "/work/restored.txt",
            mode: "text",
            encoding: "utf8",
            file_size: 5,
            payload: {
              Text: {
                lines: [{ line_index: 0, byte_offset: 0, text: "hello" }],
                spans: [],
                exhausted: true,
                indexed_lines: 1,
                match_spans: [],
              },
            },
          },
        });
      },
    });
    await controller.attach();
    const host = mount(controller);

    let sawLoading = false;
    const unsubscribe = controller.subscribe(() => {
      notifications += 1;
      if (controller.snapshot().loading || host.textContent?.includes("Loading…")) {
        sawLoading = true;
      }
    });
    try {
      // Still missing: zero notifications, zero Loading… flash.
      await controller.refreshMissing();
      expect(notifications).toBe(0);
      expect(sawLoading).toBe(false);
      expect(host.querySelector('[data-testid="quick-view-empty"]')).not.toBeNull();

      // Core finishes restoring and arms the preview: heals cleanly without flashing Loading….
      armed = true;
      await controller.refreshMissing();
      expect(sawLoading).toBe(false);
      expect(controller.snapshot().missing).toBe(false);
      expect(controller.snapshot().path).toBe("/work/restored.txt");
      expect(host.querySelector('[data-testid="quick-view-empty"]')).toBeNull();
      expect(host.textContent).toContain("hello");
    } finally {
      unsubscribe();
    }
  });

  it("queues refreshMissing when a listing event arrives while attach is still in flight", async () => {
    let resolveFirst!: (value: QueryResult) => void;
    let rejectFirst!: (reason: unknown) => void;
    let viewCalls = 0;
    const controller = createFilePreviewController({
      source: "quick-view",
      query: (q: Query): Promise<QueryResult> => {
        if (q === "QuickViewFolder") {
          return Promise.reject({ kind: "NoViewerSession", reason: "none" });
        }
        viewCalls += 1;
        if (viewCalls === 1) {
          return new Promise<QueryResult>((resolve, reject) => {
            resolveFirst = resolve;
            rejectFirst = reject;
          });
        }
        return Promise.resolve({
          View: {
            path: "/work/late.txt",
            mode: "text",
            encoding: "utf8",
            file_size: 4,
            payload: {
              Text: {
                lines: [{ line_index: 0, byte_offset: 0, text: "late" }],
                spans: [],
                exhausted: true,
                indexed_lines: 1,
                match_spans: [],
              },
            },
          },
        });
      },
    });

    const attaching = controller.attach();
    // Wait until the first QuickView query is in flight.
    await Promise.resolve();
    expect(viewCalls).toBe(1);

    // Listing completes while attach's initial query is still in flight.
    void controller.refreshMissing();
    void resolveFirst;
    rejectFirst({ kind: "NoViewerSession", reason: "streaming" });
    await attaching;

    expect(viewCalls).toBe(2);
    expect(controller.snapshot().missing).toBe(false);
    expect(controller.snapshot().path).toBe("/work/late.txt");
  });
});
