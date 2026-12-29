import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { MAX_SPLIT_PERCENT, MIN_SPLIT_PERCENT } from "./splitter";

const here = dirname(fileURLToPath(import.meta.url));
const componentSource = readFileSync(
  resolve(here, "./PaneSplitter.tsx"),
  "utf8",
);
const interactionSource = readFileSync(
  resolve(here, "./PaneSplitterInteraction.ts"),
  "utf8",
);
const mainSource = readFileSync(resolve(here, "../main.tsx"), "utf8");
const cssSource = readFileSync(resolve(here, "../styles/base.css"), "utf8");

function code(source: string): string {
  return source
    .split("\n")
    .filter((line) => {
      const trimmed = line.trim();
      return (
        !trimmed.startsWith("//") &&
        !trimmed.startsWith("/*") &&
        !trimmed.startsWith("*")
      );
    })
    .join("\n");
}

describe("PaneSplitter component structure", () => {
  const source = code(componentSource);

  it("exposes stable native separator semantics and live values", () => {
    expect(source).toContain('data-testid="pane-separator"');
    expect(source).toContain('role="separator"');
    expect(source).toContain('aria-label="Resize file panes"');
    expect(source).toContain('aria-orientation="vertical"');
    expect(source).toContain("aria-valuemin={MIN_SPLIT_PERCENT}");
    expect(source).toContain("aria-valuemax={MAX_SPLIT_PERCENT}");
    expect(source).toContain("aria-valuenow={props.value}");
    expect(source).toMatch(/aria-valuetext=\{[^}]*props\.value[^}]*%/);
    expect(source).toContain('tabindex="0"');
    expect(MAX_SPLIT_PERCENT).toBeGreaterThan(MIN_SPLIT_PERCENT);
  });

  it("constructs the interaction once and binds every returned handler directly", () => {
    expect(source).toContain('from "./PaneSplitterInteraction"');
    expect(source).toContain(
      "const interaction = createPaneSplitterInteraction({",
    );
    expect(source).toContain("getValue: () => props.value");
    expect(source).toContain("onPreview: props.onPreview");
    expect(source).toContain("onComplete: props.onComplete");
    expect(source).toMatch(/onPointerDown=\{interaction\.onPointerDown\}/);
    expect(source).toMatch(/onPointerMove=\{interaction\.onPointerMove\}/);
    expect(source).toMatch(/onPointerUp=\{interaction\.onPointerUp\}/);
    expect(source).toMatch(/onPointerCancel=\{interaction\.onPointerCancel\}/);
    expect(source).toMatch(/onKeyDown=\{interaction\.onKeyDown\}/);
    expect(source).toMatch(/onDblClick=\{interaction\.onDoubleClick\}/);
    expect(source).not.toMatch(/function on(?:Pointer|Key)/);
  });

  it("leaves arithmetic and transitions in the executable interaction", () => {
    const interaction = code(interactionSource);
    expect(interaction).toContain("pointerToSplitPercent");
    expect(interaction).toContain("transitionSplitter");
    expect(interaction).toContain('from "./splitter"');
    expect(interaction).toContain('type: "drag.begin"');
    expect(interaction).toContain('type: "drag.preview"');
    expect(interaction).toContain('type: "drag.finish"');
    expect(interaction).toContain('type: "drag.cancel"');
    expect(interaction).toContain('type: "key"');
    expect(interaction).not.toMatch(/Math\.(?:min|max|round)/);
    expect(source).not.toContain("pointerToSplitPercent");
    expect(source).not.toContain("transitionSplitter");
  });
});

describe("pane-grid production orchestration", () => {
  it("renders left pane, splitter, and right pane explicitly in that order", () => {
    const panesStart = mainSource.lastIndexOf(
      "<div",
      mainSource.indexOf('class="panes"'),
    );
    const panesEnd = mainSource.indexOf("</div>", panesStart);
    expect(panesStart).toBeGreaterThan(-1);
    expect(panesEnd).toBeGreaterThan(panesStart);
    const paneGrid = mainSource.slice(panesStart, panesEnd);

    const left = paneGrid.indexOf("pane={ws().left}");
    const splitter = paneGrid.indexOf("<PaneSplitter");
    const right = paneGrid.indexOf("pane={ws().right}");
    expect(left).toBeGreaterThan(-1);
    expect(splitter).toBeGreaterThan(left);
    expect(right).toBeGreaterThan(splitter);
    expect(paneGrid).not.toContain("<For");
    expect(paneGrid).toContain("setLiveSplitPercent");
  });

  it("drives fitting grid columns from the boot-seeded live split signal", () => {
    expect(mainSource).toContain("createSignal(props.initialPaneSplitPercent)");
    expect(mainSource).not.toContain("createSignal(DEFAULT_SPLIT_PERCENT)");
    expect(mainSource).toContain("grid-template-columns");
    expect(mainSource).toContain("liveSplitPercent()");
    expect(mainSource).toContain("calc(");
    expect(mainSource).toContain("minmax(0");
  });
});

describe("splitter styling and row-motion boundary", () => {
  it("uses existing tokens for a fixed visible drag target without motion", () => {
    const selectorStart = cssSource.indexOf(".pane-separator {");
    const selectorEnd = cssSource.indexOf("}", selectorStart);
    expect(selectorStart).toBeGreaterThan(-1);
    const rule = cssSource.slice(selectorStart, selectorEnd);

    expect(rule).toContain("var(--");
    expect(rule).toContain("ew-resize");
    expect(rule).toContain("touch-action: none");
    expect(rule).toMatch(/width:\s*var\(--[^)]+\)/);
    expect(rule).not.toContain("transition");
    expect(rule).not.toContain("animation");
  });

  it("adds no splitter-driven row selector or row motion", () => {
    const splitterRules = cssSource
      .split("}")
      .filter((rule) => rule.includes("pane-separator"))
      .join("}");
    expect(splitterRules).not.toMatch(/\.row/);
    expect(splitterRules).not.toMatch(/(?:transition|animation)\s*:/);
  });
});
