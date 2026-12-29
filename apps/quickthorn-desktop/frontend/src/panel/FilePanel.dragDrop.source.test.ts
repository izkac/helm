import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel native drag source wiring", () => {
  it("starts a row drag with its coherent rendered identity and no file data", () => {
    expect(source).toContain("onMouseDown={(event) => {");
    expect(source).not.toContain("onPointerDown=");
    expect(source).not.toContain("event.isTrusted");
    expect(source).toContain("draggable=\"false\"");
    expect(source).toContain("const rendered = window_()");
    expect(source).toContain("props.onPointerDragDown({source_id: rendered.source_id");
    expect(source).toContain("pane: props.side");
    expect(source).toContain("tab: props.tab");
    expect(source).toContain("fallback_index: entry().index");
    expect(source).toContain("generation: rendered.generation");

    expect(source).not.toMatch(/setData\([^,]+,\s*entry\(\)\.row\.(?:name|path)/);
  });
});
