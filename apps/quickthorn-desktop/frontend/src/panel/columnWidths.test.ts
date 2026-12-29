import { describe, expect, it } from "vitest";

import type { ColumnWidths, SettingsSnapshot } from "../generated/api";
import {
  COLUMN_WIDTH_MAX_PX,
  COLUMN_WIDTH_MIN_PX,
  applyColumnWidths,
  createColumnWidthsPersistence,
  persistColumnWidths,
  resizedWidths,
} from "./columnWidths";

const START: ColumnWidths = { ext: 64, size: 80, modified: 128 };

describe("resizedWidths (UX-23)", () => {
  it("widens the column right of the dragged edge as the edge moves left", () => {
    expect(resizedWidths(START, "modified", 500, 470)).toEqual({ ...START, modified: 158 });
    expect(resizedWidths(START, "ext", 300, 320)).toEqual({ ...START, ext: 44 });
  });

  it("clamps to the bounds core enforces", () => {
    expect(resizedWidths(START, "size", 100, 1000).size).toBe(COLUMN_WIDTH_MIN_PX);
    expect(resizedWidths(START, "size", 1000, 0).size).toBe(COLUMN_WIDTH_MAX_PX);
  });
});

describe("applyColumnWidths", () => {
  it("sets one custom property per column, and clears them for the defaults", () => {
    const props = new Map<string, string>();
    const style = {
      setProperty: (name: string, value: string) => void props.set(name, value),
      removeProperty: (name: string) => {
        props.delete(name);
        return "";
      },
    };
    applyColumnWidths(style, START);
    expect(Object.fromEntries(props)).toEqual({
      "--col-ext": "64px",
      "--col-size": "80px",
      "--col-modified": "128px",
    });
    applyColumnWidths(style, null);
    expect(props.size).toBe(0);
  });
});

describe("column width persistence", () => {
  const snapshot = (widths: ColumnWidths | null) =>
    ({ ui: { column_widths: widths } }) as unknown as SettingsSnapshot;

  it("writes the widths and refuses a store that did not take them", async () => {
    const patches: unknown[] = [];
    await persistColumnWidths(async (patch) => {
      patches.push(patch);
      return snapshot(patch.column_widths);
    }, START);
    expect(patches).toEqual([{ column_widths: START }]);
    await expect(persistColumnWidths(async () => snapshot(null), START)).rejects.toThrow(
      /column width persistence mismatch/,
    );
  });

  it("serializes completed drags and reports a refusal without wedging the queue", async () => {
    const written: number[] = [];
    const failures: unknown[] = [];
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => (release = resolve));
    const queue = createColumnWidthsPersistence({
      write: async (widths) => {
        if (widths.ext === 1) {
          await gate;
          throw new Error("refused");
        }
        written.push(widths.ext);
      },
      onSuccess: () => {},
      onFailure: (error) => failures.push(error),
    });
    const first = queue.persist({ ...START, ext: 1 });
    const second = queue.persist({ ...START, ext: 99 });
    expect(written).toEqual([]);
    release();
    await Promise.all([first, second]);
    expect(failures).toHaveLength(1);
    expect(written).toEqual([99]);
  });
});
