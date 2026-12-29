import { describe, expect, it } from "vitest";
import { clampContextMenuPosition, contextMenuViewportAction } from "./contextMenuGeometry";

describe("context-menu fixed geometry", () => {
  const viewport = { width: 320, height: 240 };
  const menu = { width: 96, height: 120 };
  const inset = 8;

  it("keeps an interior anchor unchanged", () => {
    const anchor = { x: 40, y: 32 };
    expect(clampContextMenuPosition({ anchor, menu, viewport, inset })).toEqual({
      left: anchor.x,
      top: anchor.y,
    });
  });

  it("clamps against the right and bottom viewport edges", () => {
    const anchor = { x: viewport.width - 2, y: viewport.height - 3 };
    expect(clampContextMenuPosition({ anchor, menu, viewport, inset })).toEqual({
      left: viewport.width - inset - menu.width,
      top: viewport.height - inset - menu.height,
    });
  });

  it("clamps negative anchors to the viewport inset", () => {
    const anchor = { x: -20, y: -30 };
    expect(clampContextMenuPosition({ anchor, menu, viewport, inset })).toEqual({
      left: inset,
      top: inset,
    });
  });

  it("pins an oversized menu to the inset without returning negative coordinates", () => {
    const oversized = { width: viewport.width + 10, height: viewport.height + 20 };
    expect(clampContextMenuPosition({ anchor: { x: 100, y: 100 }, menu: oversized, viewport, inset }))
      .toEqual({ left: inset, top: inset });
  });

  it("repositions after resize and dismisses after scroll", () => {
    expect(contextMenuViewportAction("resize")).toBe("reposition");
    expect(contextMenuViewportAction("scroll")).toBe("dismiss");
  });
});
