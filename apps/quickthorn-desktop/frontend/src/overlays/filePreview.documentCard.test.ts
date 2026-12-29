import { describe, expect, it, vi } from "vitest";

import type { ViewResult } from "../generated/api";
import {
  createFilePreviewController,
  documentKindLabel,
  segmentWindowLines,
  showsDocumentCard,
  type FilePreviewSnapshot,
} from "./filePreview";

/**
 * Document info card (quick-view-focus-and-rich-preview task 2.2): the
 * preview surface presents a card — not hex rows — when the view answer
 * carries `document_kind` and the session's mode was auto-resolved.
 * Explicit `view.set_mode hex` still wins. New file per the implementer
 * brief's file guard — `filePreview.test.ts` is pre-existing and edit-denied.
 */

function hexDocumentView(overrides: {
  document_kind?: string | null;
  path?: string;
  file_size?: number;
}): ViewResult {
  return {
    path: overrides.path ?? "/report.pdf",
    mode: "hex",
    encoding: null,
    file_size: overrides.file_size ?? 2048,
    payload: { Hex: { rows: [{ offset: 0, hex: "..", ascii: ".." }] } },
    document_kind: "document_kind" in overrides ? overrides.document_kind : "pdf",
  };
}

describe("showsDocumentCard", () => {
  function snapshot(overrides: Partial<FilePreviewSnapshot>): FilePreviewSnapshot {
    return {
      path: "/report.pdf",
      mode: "hex",
      encoding: null,
      fileSize: 2048,
      textRows: null,
      hexRows: [],
      imageInfo: null,
      folder: null,
      held: null,
      totalRows: 0,
      exhausted: true,
      position: null,
      wrap: false,
      wrapSaving: false,
      wrapError: null,
      wrapErrorKind: null,
      barMode: "closed",
      barFocusRevision: 0,
      searchDraft: "",
      matchCase: false,
      regex: false,
      searchWrap: true,
      gotoDraft: "",
      search: null,
      searchError: null,
      searchErrorKind: null,
      loading: false,
      missing: false,
      error: null,
      errorKind: null,
      documentKind: "pdf",
      modeExplicit: false,
      ...overrides,
    };
  }

  it("shows the card when a document kind is set and the mode was auto-resolved", () => {
    expect(showsDocumentCard(snapshot({ documentKind: "pdf", modeExplicit: false }))).toBe(true);
  });

  it("does not show the card once the mode was explicitly requested (explicit hex wins)", () => {
    expect(showsDocumentCard(snapshot({ documentKind: "pdf", modeExplicit: true }))).toBe(false);
  });

  it("does not show the card when there is no detected document kind", () => {
    expect(showsDocumentCard(snapshot({ documentKind: null, modeExplicit: false }))).toBe(false);
  });
});

describe("documentKindLabel", () => {
  it.each([
    ["pdf", "PDF document"],
    ["word", "Word document"],
    ["excel", "Excel spreadsheet"],
    ["powerpoint", "PowerPoint presentation"],
    ["opendocument", "OpenDocument file"],
    ["epub", "EPUB e-book"],
  ])("labels %s as %j", (kind, label) => {
    expect(documentKindLabel(kind)).toBe(label);
  });

  it("falls back to a generic label for an unknown kind", () => {
    // Discriminating against every known label, not just "truthy string".
    const known = ["PDF document", "Word document", "Excel spreadsheet",
      "PowerPoint presentation", "OpenDocument file", "EPUB e-book"];
    const fallback = documentKindLabel("rtf");
    expect(known).not.toContain(fallback);
    expect(fallback.length).toBeGreaterThan(0);
  });
});

describe("the controller tracks document_kind and mode-explicitness", () => {
  it.each(["search", "goto"] as const)("opens PDF %s against the raw text window", async (bar) => {
    let textMode = false;
    const execute = vi.fn(async () => { textMode = true; });
    const controller = createFilePreviewController({
      source: "view",
      query: async () => ({ View: textMode ? {
        ...hexDocumentView({}), mode: "text", encoding: "utf8",
        payload: { Text: { lines: [{ line_index: 0, byte_offset: 0, text: "%PDF-" }],
          spans: [], indexed_lines: 1, exhausted: true, match_spans: [] } },
      } : hexDocumentView({}) }),
      execute,
    });
    await controller.attach();
    if (bar === "search") await controller.openSearch();
    else await controller.openGoto();
    expect(execute).toHaveBeenCalledWith("view.set_mode", { target: "view", mode: "text" });
    expect(controller.snapshot()).toMatchObject({ mode: "text", modeExplicit: true, barMode: bar });
    expect(controller.snapshot().textRows).toHaveLength(1);
    await controller.requestMode("auto");
    expect(controller.snapshot().barMode).toBe("closed");
  });

  it("lands document_kind from the view answer", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({ document_kind: "word" }) }),
    });
    await controller.attach();
    expect(controller.snapshot().documentKind).toBe("word");
  });

  it("reports null document_kind for a file outside the curated list", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({ document_kind: null }) }),
    });
    await controller.attach();
    expect(controller.snapshot().documentKind).toBeNull();
  });

  it("starts every fresh attach with mode NOT explicit (auto-resolved)", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({}) }),
    });
    await controller.attach();
    expect(controller.snapshot().modeExplicit).toBe(false);
  });

  it("setModeExplicit(true) flips the flag, and a fresh attach resets it", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({}) }),
    });
    await controller.attach();
    controller.setModeExplicit(true);
    expect(controller.snapshot().modeExplicit).toBe(true);

    await controller.attach();
    expect(controller.snapshot().modeExplicit).toBe(false);
  });

  it("openInSystemViewer dispatches file.open_system for the viewed path through the injected executor", async () => {
    const execute = vi.fn().mockResolvedValue(null);
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({ path: "/docs/report.pdf" }) }),
      execute,
    });
    await controller.attach();

    await controller.openInSystemViewer();

    expect(execute).toHaveBeenCalledWith("file.open_system", { path: "/docs/report.pdf" });
  });

  it("openInSystemViewer rejects when no executor is wired — a no-op must fail the test, not silently succeed", async () => {
    const controller = createFilePreviewController({
      source: "view",
      query: () => Promise.resolve({ View: hexDocumentView({}) }),
    });
    await controller.attach();

    await expect(controller.openInSystemViewer()).rejects.toThrow();
  });
});

describe("segmentWindowLines carries the Number syntax kind through", () => {
  it("maps a numeric-literal span to a \"number\" segment", () => {
    const rows = segmentWindowLines(
      [{ line_index: 0, byte_offset: 0, text: "x = 42" }],
      [{ start: 4, end: 6, kind: "number" }],
    );
    expect(rows[0]!.segments).toEqual([
      { text: "x = ", kind: "plain" },
      { text: "42", kind: "number" },
    ]);
  });
});
