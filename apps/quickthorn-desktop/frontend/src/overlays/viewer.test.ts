import { describe, expect, it } from "vitest";

import { dismissViewer, focusPaneRows } from "./viewer";

describe("dismissViewer", () => {
  it("executes view.close, clears the open signal, then focuses the pane", async () => {
    const calls: string[] = [];
    await dismissViewer({
      execute: async (id) => {
        calls.push(`execute:${id}`);
      },
      clearOpen: () => {
        calls.push("clearOpen");
      },
      focusPane: () => {
        calls.push("focusPane");
      },
    });
    expect(calls).toEqual(["execute:view.close", "clearOpen", "focusPane"]);
  });

  it("still clears and focuses when view.close refuses (no session)", async () => {
    const calls: string[] = [];
    await dismissViewer({
      execute: async () => {
        calls.push("execute");
        throw new Error("no viewer session");
      },
      clearOpen: () => {
        calls.push("clearOpen");
      },
      focusPane: () => {
        calls.push("focusPane");
      },
    });
    expect(calls).toEqual(["execute", "clearOpen", "focusPane"]);
  });

  it("does not execute a different command id (discriminating)", async () => {
    const ids: string[] = [];
    await dismissViewer({
      execute: async (id) => {
        ids.push(id);
      },
      clearOpen: () => {},
      focusPane: () => {},
    });
    expect(ids).toEqual(["view.close"]);
    expect(ids).not.toContain("view.open");
  });
});

describe("focusPaneRows", () => {
  it("focuses the element with the active pane rows test id", () => {
    const focused: string[] = [];
    const left = {
      getAttribute: (name: string) =>
        name === "data-testid" ? "pane-left-rows" : null,
      focus: () => {
        focused.push("left");
      },
    };
    const right = {
      getAttribute: (name: string) =>
        name === "data-testid" ? "pane-right-rows" : null,
      focus: () => {
        focused.push("right");
      },
    };
    const root = {
      querySelector: (sel: string) => {
        if (sel === '[data-testid="pane-right-rows"]') return right;
        if (sel === '[data-testid="pane-left-rows"]') return left;
        return null;
      },
    };
    focusPaneRows("right", root as unknown as ParentNode);
    expect(focused).toEqual(["right"]);
    // Discriminating loser: left must not have been focused.
    expect(focused).not.toContain("left");
  });

  it("no-ops when the pane rows element is missing", () => {
    const root = { querySelector: () => null };
    expect(() => focusPaneRows("left", root as unknown as ParentNode)).not.toThrow();
  });
});

/**
 * Vitest cannot render Solid JSX in the node env. Structural guards mirror the
 * keymap editor source-shape tests: prove the overlay follows the
 * shell-overlay contract and renders through the SHARED FilePreview surface
 * (first-class-file-preview) rather than a private paged list.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

describe("ViewerOverlay source shape", () => {
  const overlayPath = fileURLToPath(
    new URL("./ViewerOverlay.tsx", import.meta.url),
  );

  function code(): string {
    return readFileSync(overlayPath, "utf8")
      .split("\n")
      .filter((line) => {
        const t = line.trim();
        return !t.startsWith("*") && !t.startsWith("//") && !t.startsWith("/*");
      })
      .join("\n");
  }

  it("is a native dialog with the single closeShellDialog close path", () => {
    const source = code();
    expect(source).toContain("<dialog");
    expect(source).toContain("shell-overlay");
    expect(source).toContain("closeShellDialog");
    expect(source).toContain('"F3"');
    expect(source).toContain("onClose");
  });

  it("renders through the shared FilePreview surface, focusable for keys", () => {
    const source = code();
    expect(source).toContain("createFilePreviewController");
    expect(source).toContain('source: "view"');
    expect(source).toContain("<FilePreview");
    expect(source).toContain("focusable");
    // No private window queries: the controller owns every Query::View.
    expect(source).not.toContain("View: {");
    // Mode switches re-attach under a fresh generation.
    expect(source).toContain("controller.requestMode(mode)");
    expect(source).toContain("controller.attach()");
    // view.close belongs to the parent dismiss path, never this file.
    expect(source).not.toContain('"view.close"');
  });

  it("keeps meta, mode controls, and the text-mode wrap toggle", () => {
    const source = code();
    expect(source).toContain("viewer-meta");
    expect(source).toContain("viewer-mode-controls");
    expect(source).toContain("viewer-wrap-toggle");
    expect(source).toContain("previewMetaLabel");
  });

  it("handles Ctrl+F and Ctrl+G locally while the modal suppresses global chords", () => {
    const source = code();
    expect(source).toContain('event.key.toLowerCase() === "f"');
    expect(source).toContain('event.key.toLowerCase() === "g"');
    expect(source).toContain("controller.openSearch()");
    expect(source).toContain("controller.openGoto()");
    expect(source).toContain("onBarClosed");
  });
});
