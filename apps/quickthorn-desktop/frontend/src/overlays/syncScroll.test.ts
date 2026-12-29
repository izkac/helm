import { expect, it } from "vitest";
import { syncScroll, SYNC_WINDOW, SYNC_ROW_HEIGHT } from "./syncScroll";

it("keeps all rows reachable beyond the browser height limit", () => {
  for (const total of [0, 3, 96, 125_001, 1_000_000]) {
    const loaded = Math.min(total, SYNC_WINDOW);
    const height = 461;
    const initial = syncScroll(total, height, 0, 0, loaded);
    expect(initial.before).toBe(0);
    expect(initial.max).toBeLessThan(16_000_000);
    for (const part of [0, 0.1, 0.5, 0.998, 1]) {
      const top = initial.max * part;
      const { start } = syncScroll(total, height, top, 0, loaded);
      const view = syncScroll(total, height, top, start, loaded);
      expect(view.start).toBe(start);
      expect(view.before + view.after + loaded * SYNC_ROW_HEIGHT).toBe(Math.min(total * SYNC_ROW_HEIGHT, initial.max + height));
      expect(view.first).toBeGreaterThanOrEqual(start);
      expect(view.end).toBeLessThanOrEqual(start + loaded);
      if (part === 1) {
        expect(view.end).toBe(total);
        expect(view.after).toBe(0);
      }
    }
  }
});
