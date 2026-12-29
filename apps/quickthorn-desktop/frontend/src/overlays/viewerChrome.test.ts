import { describe, expect, it, vi } from "vitest";

import type { QueryResult, SettingsSnapshot } from "../generated/api";
import {
  headerDoubleClickTogglesMaximize,
  isMaximizeShortcut,
  persistMaximized,
  readMaximizedPreference,
} from "./viewerChrome";

/**
 * Pure viewer-chrome helpers (viewer-dialog-redesign): the maximize
 * preference's settings round trip and the two toggle predicates
 * (Alt+Enter, header double-click). Extracted so they are unit-testable
 * without rendering the Solid component — vitest runs `environment: "node"`
 * (no DOM), and Solid's compiled JSX touches `document` at module load, so
 * `ViewerOverlay.tsx` itself is only ever string-audited (see
 * `viewer.test.ts`'s "ViewerOverlay source shape" tests).
 */

function settingsFixture(overrides: Partial<SettingsSnapshot["viewer"]> = {}): QueryResult {
  return {
    Settings: {
      ui: { first_run_seen: true, theme: "system" },
      keymap: { preset: "quickthorn-default" },
      tools: { editor: "" },
      viewer: {
        default_mode: "auto",
        maximized_f3: false,
        wrap_f3: false,
        wrap_quick_view: false,
        ...overrides,
      },
      panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
      safety: { confirm_permanent_delete: true },
    },
  } as QueryResult;
}

describe("readMaximizedPreference", () => {
  it("reads viewer.maximized_f3 from the Settings query result", async () => {
    const query = vi.fn().mockResolvedValue(settingsFixture({ maximized_f3: true }));
    await expect(readMaximizedPreference(query)).resolves.toBe(true);
  });

  it("reads false when the persisted preference is false (discriminating)", async () => {
    const query = vi.fn().mockResolvedValue(settingsFixture({ maximized_f3: false }));
    await expect(readMaximizedPreference(query)).resolves.toBe(false);
  });

  it("throws when the query result is not a Settings result", async () => {
    const query = vi.fn().mockResolvedValue({ Session: {} } as unknown as QueryResult);
    await expect(readMaximizedPreference(query)).rejects.toThrow(/Settings/);
  });
});

describe("persistMaximized", () => {
  it("dispatches UpdateSettings with exactly maximized_f3", async () => {
    const dispatch = vi.fn().mockResolvedValue(null);
    await persistMaximized(dispatch, true);
    expect(dispatch).toHaveBeenCalledWith({ UpdateSettings: { maximized_f3: true } });
    expect(dispatch).toHaveBeenCalledTimes(1);
  });

  it("persists false as well (discriminating loser: not just truthy)", async () => {
    const dispatch = vi.fn().mockResolvedValue(null);
    await persistMaximized(dispatch, false);
    expect(dispatch).toHaveBeenCalledWith({ UpdateSettings: { maximized_f3: false } });
  });

  it("swallows a dispatch failure (fire-and-forget, like wrap) instead of throwing", async () => {
    const dispatch = vi.fn().mockRejectedValue(new Error("offline"));
    const errorSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    await expect(persistMaximized(dispatch, true)).resolves.toBeUndefined();
    expect(errorSpy).toHaveBeenCalled();
    errorSpy.mockRestore();
  });
});

describe("isMaximizeShortcut", () => {
  it("is true for a bare Alt+Enter", () => {
    expect(isMaximizeShortcut({ key: "Enter", altKey: true, ctrlKey: false, metaKey: false })).toBe(
      true,
    );
  });

  it("is false when Ctrl also holds (discriminating loser)", () => {
    expect(isMaximizeShortcut({ key: "Enter", altKey: true, ctrlKey: true, metaKey: false })).toBe(
      false,
    );
  });

  it("is false when Meta also holds", () => {
    expect(isMaximizeShortcut({ key: "Enter", altKey: true, ctrlKey: false, metaKey: true })).toBe(
      false,
    );
  });

  it("is false for a different key entirely", () => {
    expect(isMaximizeShortcut({ key: "a", altKey: true, ctrlKey: false, metaKey: false })).toBe(
      false,
    );
  });

  it("is false without Alt", () => {
    expect(isMaximizeShortcut({ key: "Enter", altKey: false, ctrlKey: false, metaKey: false })).toBe(
      false,
    );
  });
});

describe("headerDoubleClickTogglesMaximize", () => {
  it("is true when the double-click target is not inside a button", () => {
    const target = { closest: () => null };
    expect(headerDoubleClickTogglesMaximize(target)).toBe(true);
  });

  it("is false when the double-click target is inside a button (discriminating)", () => {
    const target = { closest: (sel: string) => (sel === "button" ? {} : null) };
    expect(headerDoubleClickTogglesMaximize(target)).toBe(false);
  });
});
