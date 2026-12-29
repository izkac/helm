/**
 * Search activation focuses `[data-setting-id]` after the destination
 * section mounts. Appearance/Tools/General keep those nodes behind async
 * `Show`s, so a one-shot rAF misses. The helper retries until the node
 * exists, then focuses it; if it never appears, it stops without throwing.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it, vi } from "vitest";

import { focusSettingWhenPresent } from "./focusSetting";

describe("focusSettingWhenPresent", () => {
  it("focuses the control after earlier queries miss", () => {
    const focus = vi.fn();
    let queries = 0;
    const root = {
      querySelector: (selector: string) => {
        expect(selector).toBe('[data-setting-id="tools.editor"]');
        queries += 1;
        if (queries <= 3) return null;
        return { focus };
      },
    };
    const queued: Array<() => void> = [];

    focusSettingWhenPresent(root, "tools.editor", {
      schedule: (cb) => queued.push(cb),
    });

    expect(focus).not.toHaveBeenCalled();
    expect(queries).toBe(1);

    queued.shift()!();
    expect(queries).toBe(2);
    expect(focus).not.toHaveBeenCalled();

    queued.shift()!();
    expect(queries).toBe(3);
    expect(focus).not.toHaveBeenCalled();

    queued.shift()!();
    expect(queries).toBe(4);
    expect(focus).toHaveBeenCalledTimes(1);
    expect(queued).toHaveLength(0);
  });

  it("stops without throwing when the control never appears", () => {
    let queries = 0;
    const root = {
      querySelector: () => {
        queries += 1;
        return null;
      },
    };
    const queued: Array<() => void> = [];

    expect(() => {
      focusSettingWhenPresent(
        root,
        "tools.editor",
        { schedule: (cb) => queued.push(cb) },
        4,
      );
    }).not.toThrow();

    while (queued.length > 0) {
      queued.shift()!();
    }
    expect(queries).toBe(4);
    expect(queued).toHaveLength(0);
  });
});

describe("SettingsOverlay search activation", () => {
  it("calls focusSettingWhenPresent instead of a one-shot rAF", () => {
    const overlay = readFileSync(new URL("./SettingsOverlay.tsx", import.meta.url), "utf8");
    expect(overlay).toMatch(/focusSettingWhenPresent\(/);
  });
});
