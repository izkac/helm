import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

/**
 * Source-shape audit for the document card + number syntax styling
 * (quick-view-focus-and-rich-preview task 2.2): `FilePreview.tsx` cannot be
 * rendered in this suite (`environment: "node"`, no DOM — see
 * `filePreview.source.test.ts`'s header), so the markup/wiring the pure
 * logic in `filePreview.ts` feeds is pinned here as source text. New file
 * per the implementer brief's file guard — `filePreview.source.test.ts` is
 * pre-existing and edit-denied.
 */
const component = readFileSync(new URL("./FilePreview.tsx", import.meta.url), "utf8");
const controller = readFileSync(new URL("./filePreview.ts", import.meta.url), "utf8");
const viewerOverlay = readFileSync(new URL("./ViewerOverlay.tsx", import.meta.url), "utf8");
const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const tokens = readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8");

const compact = (s: string) => s.replace(/\s+/g, "");

describe("document card presentation (source audit)", () => {
  it("shows the card instead of hex/text rows, driven by the pure showsDocumentCard predicate", () => {
    expect(component).toContain("showsDocumentCard(snap())");
    // The pinned rows/hex condition (filePreview.source.test.ts) must still
    // appear verbatim — the card guards it, does not replace its logic.
    expect(component).toContain("snap().textRows != null || snap().hexRows != null");
  });

  it("labels the kind, names the file, sizes it, and offers a real open action", () => {
    expect(component).toContain("documentKindLabel(");
    expect(compact(component)).toContain('data-testid={`${props.testIdPrefix}-document-card`}');
    expect(compact(component)).toContain('data-testid={`${props.testIdPrefix}-open-system`}');
  });

  it("the open button dispatches through the controller's production command path, not a stub", () => {
    expect(compact(component)).toContain("props.controller.openInSystemViewer()");
  });
});

describe("number syntax segment (source audit)", () => {
  it("maps the number span kind to its own CSS class, same shape as keyword/comment/string", () => {
    expect(compact(controller)).toContain(
      '"file-preview__seg--number":segment.kind==="number"',
    );
  });

  it("styles the class from a dedicated token, not a literal color", () => {
    expect(css).toContain(".file-preview__seg--number");
    const block = css.slice(
      css.indexOf(".file-preview__seg--number"),
      css.indexOf("}", css.indexOf(".file-preview__seg--number")),
    );
    expect(block).toContain("var(--syntax-number)");
  });
});

describe("--syntax-number token (source audit)", () => {
  it("is declared in the base (dark), light, system-light, and night-quickthorn blocks", () => {
    const base = tokens.slice(0, tokens.indexOf(':root[data-theme="light"]'));
    const light = tokens.slice(
      tokens.indexOf(':root[data-theme="light"]'),
      tokens.indexOf("@media (prefers-color-scheme: light)"),
    );
    const systemLight = tokens.slice(
      tokens.indexOf("@media (prefers-color-scheme: light)"),
      tokens.indexOf(':root[data-theme="night-quickthorn"]'),
    );
    const nightQuickthorn = tokens.slice(tokens.indexOf(':root[data-theme="night-quickthorn"]'));
    for (const [name, block] of [
      ["base/dark", base],
      ["light", light],
      ["system-light", systemLight],
      ["night-quickthorn", nightQuickthorn],
    ] as const) {
      expect(block, `--syntax-number missing from the ${name} block`).toContain(
        "--syntax-number:",
      );
    }
  });
});

describe("explicit view.set_mode marks the session non-auto-resolved (source audit)", () => {
  it("the shared controller reattaches the requested raw mode after dispatch", () => {
    expect(compact(viewerOverlay)).toContain("controller.requestMode(mode)");
    const code = compact(controller);
    expect(code.indexOf('executeOrThrow("view.set_mode",{target,mode})')).toBeLessThan(
      code.indexOf('awaitattach(mode!=="auto")'),
    );
  });
});
