import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

/**
 * Source-shape audit for the redesigned viewer chrome (viewer-dialog-
 * redesign, task 2.2): `ViewerOverlay.tsx` cannot be rendered under vitest's
 * `environment: "node"` (Solid's compiled JSX touches `document` at module
 * load — see `viewerChrome.test.ts`'s header comment), so this pins the
 * header/toolbar/status wiring, the new testids, and the maximize round
 * trip the same way `filePreview.source.test.ts` pins the shared preview's
 * fetch discipline: by grepping the real source, not a rendered fake.
 */
const overlayPath = fileURLToPath(new URL("./ViewerOverlay.tsx", import.meta.url));
const cssPath = fileURLToPath(new URL("../styles/base.css", import.meta.url));

function code(): string {
  return readFileSync(overlayPath, "utf8")
    .split("\n")
    .filter((line) => {
      const t = line.trim();
      return !t.startsWith("*") && !t.startsWith("//") && !t.startsWith("/*");
    })
    .join("\n");
}

function css(): string {
  return readFileSync(cssPath, "utf8");
}

describe("ViewerOverlay chrome: header identity + window controls", () => {
  it("keeps the dialog's shell-overlay/viewer-overlay classes and testid", () => {
    const source = code();
    expect(source).toContain('class="shell-overlay viewer-overlay"');
    expect(source).toContain('data-testid="viewer-overlay"');
  });

  it("renders the file glyph and a filename/parent-directory identity block", () => {
    const source = code();
    expect(source).toContain("viewer-overlay__header");
    expect(source).toContain("phosphorPaths.file");
    expect(source).toContain("viewer-overlay__filename");
    expect(source).toContain("viewer-overlay__dirname");
  });

  it("has a maximize-toggle button reflecting state, and keeps viewer-close in the header", () => {
    const source = code();
    expect(source).toContain('data-testid="viewer-maximize-toggle"');
    expect(source).toContain("phosphorPaths.cornersIn");
    expect(source).toContain("phosphorPaths.cornersOut");
    expect(source).toContain('aria-pressed={maximized()}');
    expect(source).toContain('data-testid="viewer-close"');
    expect(source).toContain("phosphorPaths.close");
    // Close still runs through the single dismiss path, not a private one.
    expect(source).toContain("requestClose()");
    expect(source).toContain("closeShellDialog(dialogRef)");
  });

  it("gives both icon-only header buttons an explicit accessible name", () => {
    const source = code();
    // Icon-only buttons: `title` alone is a fragile accessible name across
    // assistive tech, so both carry an explicit aria-label too.
    expect(source).toContain('aria-label={maximized() ? "Restore" : "Maximize"}');
    expect(source).toContain('aria-label="Close"');
  });

  it("double-clicking the header toggles maximize through the extracted predicate", () => {
    const source = code();
    expect(source).toContain("onDblClick={onHeaderDblClick}");
    expect(source).toContain("headerDoubleClickTogglesMaximize");
    expect(source).toContain("toggleMaximize()");
  });
});

describe("ViewerOverlay chrome: maximize preference round trip", () => {
  it("reads viewer.maximized_f3 from core truth at mount, not a local default", () => {
    const source = code();
    expect(source).toContain("readMaximizedPreference");
    expect(source).toContain("setMaximized(value)");
    // Mirrors wrap's pattern: the same Settings query, not a private one.
    expect(source).toContain('query("Settings")');
  });

  it("persists the toggle via UpdateSettings maximized_f3, fire-and-forget like wrap", () => {
    const source = code();
    expect(source).toContain("persistMaximized(dispatch, next)");
    expect(source).toContain('classList={{ "viewer-overlay--maximized": maximized() }}');
  });

  it("Alt+Enter toggles maximize through the extracted shortcut predicate", () => {
    const source = code();
    expect(source).toContain("isMaximizeShortcut(event)");
    expect(source).toContain("toggleMaximize");
  });
});

describe("ViewerOverlay chrome: toolbar", () => {
  it("renders the mode buttons as one segmented group, testids and dispatch preserved", () => {
    const source = code();
    expect(source).toContain('data-testid="viewer-mode-controls"');
    expect(source).toContain("viewer-overlay__segmented");
    expect(source).toContain("viewer-overlay__segment");
    expect(source).toContain("data-testid={`viewer-mode-${option.id}`}");
    expect(source).toContain("controller.requestMode(mode)");
    expect(source).toContain("controller.attach()");
  });

  it("keeps the text-mode wrap toggle", () => {
    const source = code();
    expect(source).toContain('data-testid="viewer-wrap-toggle"');
    expect(source).toContain("controller.setWrapPersisted");
  });

  it("adds discoverable search and go-to-line buttons calling the shortcut functions", () => {
    const source = code();
    expect(source).toContain('data-testid="viewer-search-open"');
    expect(source).toContain('title="Ctrl+F"');
    expect(source).toContain("onClick={() => controller.openSearch()}");
    expect(source).toContain('data-testid="viewer-goto-open"');
    expect(source).toContain('title="Ctrl+G"');
    expect(source).toContain("onClick={() => controller.openGoto()}");
  });
});

describe("ViewerOverlay chrome: content + status bar", () => {
  it("wraps FilePreview in the flexed body, unchanged props", () => {
    const source = code();
    expect(source).toContain('class="viewer-overlay__body"');
    expect(source).toContain("<FilePreview");
    expect(source).toContain("controller={controller}");
    expect(source).toContain('testIdPrefix="viewer"');
    expect(source).toContain("focusable");
    expect(source).toContain("onBarClosed");
  });

  it("keeps viewer-meta as one element whose children carry path/mode/stats", () => {
    const source = code();
    expect(source).toContain('data-testid="viewer-meta"');
    expect(source).toContain('data-testid="viewer-path"');
    expect(source).toContain('data-testid="viewer-mode"');
    expect(source).toContain('data-testid="viewer-stats"');
    expect(source).toContain("previewMetaLabel(snap())");
  });
});

describe("ViewerOverlay chrome: CSS class wiring (pinned)", () => {
  it("defines the dedicated sizing states with no size-transition animation", () => {
    const stylesheet = css();
    expect(stylesheet).toContain(".viewer-overlay {");
    expect(stylesheet).toContain("width: max(90vw, min(110rem, 96vw))");
    expect(stylesheet).toContain("height: 92vh");
    expect(stylesheet).toContain(".viewer-overlay--maximized {");
    expect(stylesheet).toContain("width: 100vw");
    expect(stylesheet).toContain("height: 100vh");
    expect(stylesheet).toContain("border-radius: 0");
  });

  it("clears the native dialog max-size caps on both axes", () => {
    const stylesheet = css();
    const viewerBlock = stylesheet.slice(
      stylesheet.indexOf(".viewer-overlay {"),
      stylesheet.indexOf(".viewer-overlay--maximized {"),
    );
    expect(viewerBlock).toContain("max-width: none");
    expect(viewerBlock).toContain("max-height: none");
  });

  it("defines header/toolbar/body/status chrome classes", () => {
    const stylesheet = css();
    for (const cls of [
      ".viewer-overlay__header",
      ".viewer-overlay__identity",
      ".viewer-overlay__file-icon",
      ".viewer-overlay__header-actions",
      ".viewer-overlay__icon-btn",
      ".viewer-overlay__toolbar",
      ".viewer-overlay__segmented",
      ".viewer-overlay__segment",
      ".viewer-overlay__segment--active",
      ".viewer-overlay__body",
      ".viewer-overlay__status",
      ".viewer-overlay__status-path",
    ]) {
      expect(stylesheet).toContain(cls);
    }
  });

  it("reuses gated token pairs for the segmented control's selected state (no new pair)", () => {
    const stylesheet = css();
    const activeBlock = stylesheet.slice(stylesheet.indexOf(".viewer-overlay__segment--active"));
    expect(activeBlock.slice(0, 200)).toContain("background: var(--action-fill)");
    expect(activeBlock.slice(0, 200)).toContain("color: var(--action-ink)");
  });

  it("the viewer-overlay__body loses the 60vh cap in favor of flex: 1; min-height: 0", () => {
    const stylesheet = css();
    const bodyBlock = stylesheet.slice(
      stylesheet.indexOf(".viewer-overlay__body {"),
      stylesheet.indexOf(".viewer-overlay__body {") + 200,
    );
    expect(bodyBlock).toContain("flex: 1");
    expect(bodyBlock).toContain("min-height: 0");
    expect(bodyBlock).not.toContain("60vh");
  });
});

describe("ViewerOverlay initial focus (UX-07)", () => {
  it("focuses the preview body (text/hex scroller or image frame), not a header button", () => {
    const source = code();
    expect(source).toContain('dialogRef?.querySelector<HTMLElement>("[data-preview-body]")?.focus();');
    expect(source).toContain("queueMicrotask(focusBody);");
    expect(source).toContain("onBarClosed={focusBody}");
    expect(source).not.toContain('[data-testid="viewer-scroller"]');
  });
});
