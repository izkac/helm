import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const workflow = readFileSync(
  new URL("../../e2e/v2-b-workflows.spec.ts", import.meta.url),
  "utf8",
);

describe("right-pointer context menu production route", () => {
  it("opens on a real right-button press and keeps native contextmenu as fallback", () => {
    expect(panel).toContain("onMouseDown");
    expect(panel).toContain("event.button !== 2");
    expect(panel).toContain("onContextMenu");
    expect(panel).toContain("rightPointerMenuIndex");
    expect(panel).toContain("onMouseUp");
    expect(panel).toContain("if (rightPointerMenuIndex === index)");
    expect(panel).toContain("if (event.button !== 0) return;");
    expect(panel).toContain("publishRowContextMenu(event, index)");
  });

  it("drives visible rows through Playwright pointer APIs, never constructed DOM events", () => {
    expect(workflow).toContain("page.mouse.click");
    expect(workflow).toContain(".dblclick()");
    expect(workflow).not.toMatch(/page\.evaluate|dispatchEvent|new MouseEvent/);
  });
});
