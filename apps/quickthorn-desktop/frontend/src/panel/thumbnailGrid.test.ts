import { describe, expect, it, vi } from "vitest";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));

import { cursorMovementDispatch } from "./cursorMovement";
import {
  columnCellText, columnSetLabel, gridColumnsFor, gridPlacement, thumbnailKey, thumbnailUrl, tileGeometry,
} from "./thumbnailGrid";
import { registerVerticalStep, verticalStep } from "./viewports";
import { parseCacheMb } from "../overlays/thumbnailSettings";

describe("thumbnail grid geometry", () => {
  it("fits whole tiles, never fewer than one or more than core's 64", () => {
    const medium = tileGeometry("medium");
    expect(medium.imagePx).toBe(128);
    expect(gridColumnsFor(medium.widthPx * 4 + 10, medium)).toBe(4);
    expect(gridColumnsFor(10, medium)).toBe(1);
    expect(gridColumnsFor(0, medium)).toBe(1);
    expect(gridColumnsFor(1_000_000, tileGeometry("small"))).toBe(64);
  });

  it("pads a window that starts mid-row so every entry keeps its column", () => {
    expect(gridPlacement(0, 4)).toEqual({ topRow: 0, leading: 0 });
    expect(gridPlacement(10, 4)).toEqual({ topRow: 2, leading: 2 });
    expect(gridPlacement(7, 1)).toEqual({ topRow: 7, leading: 0 });
  });
});

describe("column-set cells", () => {
  it("labels only the sets that add a column", () => {
    expect(columnSetLabel("media")).toBe("Dimensions");
    expect(columnSetLabel("permissions")).toBe("Attributes");
    expect(columnSetLabel("default")).toBeNull();
    expect(columnSetLabel("git")).toBeNull();
    expect(columnSetLabel(undefined)).toBeNull();
  });

  it("shows pending, dimensions, a capture date, and attribute names, never invented zeros", () => {
    expect(columnCellText(undefined)).toEqual({ text: "" });
    expect(columnCellText({ media: "pending" }).text).toBe("…");
    expect(columnCellText({ media: { ready: { width: 300, height: 150, taken: "2024-05-01" } } }))
      .toEqual({ text: "300 × 150", title: "Taken 2024-05-01" });
    expect(columnCellText({ media: { ready: { taken: "2024-05-01" } } }).text).toBe("2024-05-01");
    expect(columnCellText({ media: { ready: {} } }).text).toBe("");
    expect(columnCellText({ attributes: "rh---" })).toEqual({ text: "rh---", title: "read-only, hidden" });
    expect(columnCellText({ attributes: "-----" }).title).toBeUndefined();
  });

  it("only a ready thumbnail has a key", () => {
    expect(thumbnailKey({ ready: { key: "k", width: 1, height: 1 } })).toBe("k");
    expect(thumbnailKey("pending")).toBeNull();
    expect(thumbnailKey("unavailable")).toBeNull();
    expect(thumbnailKey(null)).toBeNull();
  });
});

describe("thumbnail images", () => {
  it("asks core once per key and forgets keys core already evicted", async () => {
    boundary.query.mockReset().mockImplementation(async (q: { Thumbnail: { key: string } }) => ({
      Thumbnail: q.Thumbnail.key === "gone" ? null : { key: q.Thumbnail.key, width: 1, height: 1, png_base64: "iVBOR" },
    }));
    expect(await thumbnailUrl("a")).toBe("data:image/png;base64,iVBOR");
    expect(await thumbnailUrl("a")).toBe("data:image/png;base64,iVBOR");
    expect(boundary.query).toHaveBeenCalledTimes(1);
    expect(await thumbnailUrl("gone")).toBeNull();
    await thumbnailUrl("gone");
    expect(boundary.query).toHaveBeenCalledTimes(3);
  });
});

describe("grid-aware Up/Down", () => {
  it("moves a whole grid row, so held keys combine into whole-row pages", () => {
    expect(cursorMovementDispatch("cursor.down", undefined)?.rows).toBe(1);
    expect(cursorMovementDispatch("cursor.down", undefined, 5)?.rows).toBe(5);
    expect(verticalStep("left")).toBe(1);
    const unregister = registerVerticalStep("left", () => 6);
    expect(verticalStep("left")).toBe(6);
    unregister();
    expect(verticalStep("left")).toBe(1);
  });
});

describe("thumbnail memory setting", () => {
  it("accepts whole numbers and leaves the range to core", () => {
    expect(parseCacheMb(" 64 ")).toBe(64);
    expect(parseCacheMb("4")).toBe(4);
    expect(parseCacheMb("12.5")).toBeNull();
    expect(parseCacheMb("lots")).toBeNull();
  });
});
