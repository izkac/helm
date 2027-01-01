import { describe, expect, it, vi } from "vitest";

import type { ThemeChoice } from "../generated/api";
import { THEME_OPTIONS, themeLabel } from "../overlays/appearance";
import {
  LOADING_THEME_COPY,
  LOAD_THEME_ERROR_COPY,
  MENU_THEME_OPTIONS,
  menuThemeSubtitle,
  SettingsMenuThemeController,
  menuThemeIdsMatchAppearance,
  saveThemeErrorCopy,
  savingThemeDetail,
  savingThemeHeadline,
  savingThemeStatus,
  type MenuThemeSettings,
  type SettingsMenuThemeSnapshot,
} from "./settingsMenuTheme";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function recorder() {
  const snapshots: SettingsMenuThemeSnapshot[] = [];
  const late: string[] = [];
  return {
    snapshots,
    late,
    callbacks: {
      onChange: (snapshot: SettingsMenuThemeSnapshot) => {
        snapshots.push(snapshot);
      },
      onLateError: (message: string) => {
        late.push(message);
      },
    },
    last(): SettingsMenuThemeSnapshot {
      return snapshots[snapshots.length - 1]!;
    },
  };
}

describe("MENU_THEME_OPTIONS", () => {
  it.each([
    ["standard", ["Daylight", "Night Quickthorn", "System", "Dark"]],
    ["modern", ["Porcelain", "Harbor", "System", "Carbon"]],
  ] as const)("lists the %s themes in the pictured order", (background, labels) => {
    expect(MENU_THEME_OPTIONS.map((option) => option.id)).toEqual(["light", "night-quickthorn", "system", "dark"]);
    expect(MENU_THEME_OPTIONS.map((option) => themeLabel(option.id, background))).toEqual(labels);
    expect(menuThemeSubtitle("system", background)).toBe("Match your device");
  });

  // UX-29: the two dark themes looked like duplicates; each row now says
  // what sets it apart.
  it("describes every theme of both styles in one distinct line", () => {
    for (const background of ["standard", "modern"] as const) {
      const subtitles = MENU_THEME_OPTIONS.map((option) => menuThemeSubtitle(option.id, background));
      expect(subtitles.every((subtitle) => subtitle.length > 0)).toBe(true);
      expect(new Set(subtitles).size).toBe(subtitles.length);
    }
    expect(menuThemeSubtitle("night-quickthorn", "standard")).toMatch(/navy/i);
    expect(menuThemeSubtitle("dark", "standard")).toMatch(/neutral/i);
    expect(menuThemeSubtitle("night-quickthorn", "modern")).toMatch(/blue/i);
    expect(menuThemeSubtitle("dark", "modern")).toMatch(/charcoal/i);
  });

  it("covers every Appearance theme id", () => {
    expect(menuThemeIdsMatchAppearance()).toBe(true);
    expect(new Set(THEME_OPTIONS.map((option) => option.id))).toEqual(
      new Set(MENU_THEME_OPTIONS.map((option) => option.id)),
    );
  });
});

describe("theme save copy", () => {
  it("names the pending and current themes the way S03 pictures them", () => {
    expect(savingThemeHeadline("night-quickthorn", "standard")).toBe("Saving Night Quickthorn…");
    expect(savingThemeDetail("light", "standard")).toBe("Daylight stays active until saved.");
    expect(savingThemeStatus("night-quickthorn", "light", "standard")).toBe(
      "Saving Night Quickthorn… Daylight stays active until saved.",
    );
  });

  it("uses the Modern names with Modern", () => {
    expect(savingThemeStatus("dark", "light", "modern")).toBe("Saving Carbon… Porcelain stays active until saved.");
    expect(saveThemeErrorCopy("night-quickthorn", "modern")).toBe(
      "Could not save Harbor. Your previous theme is still active.",
    );
  });
});

describe("SettingsMenuThemeController", () => {
  it("shows loading with no guessed selection, then the stored value", async () => {
    const rec = recorder();
    const pending = deferred<MenuThemeSettings>();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: () => pending.promise,
      write: vi.fn(),
    });
    const opened = controller.open();
    expect(rec.last()).toMatchObject({
      read: "loading",
      current: null,
      highlight: null,
      status: LOADING_THEME_COPY,
    });
    pending.resolve({ theme: "light" });
    await opened;
    expect(rec.last()).toMatchObject({
      read: "ready",
      current: "light",
      highlight: "light",
      pending: null,
      status: null,
    });
  });

  it("shows a read error with Retry copy and no selected value", async () => {
    const rec = recorder();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: () => Promise.reject(new Error("store down")),
      write: vi.fn(),
    });
    await controller.open();
    expect(rec.last()).toMatchObject({
      read: "read-error",
      current: null,
      highlight: null,
      readError: LOAD_THEME_ERROR_COPY,
      status: LOAD_THEME_ERROR_COPY,
    });
  });

  it("moves highlight with arrows without writing", async () => {
    const rec = recorder();
    const write = vi.fn(async (theme: ThemeChoice) => ({ theme }));
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write,
    });
    await controller.open();
    controller.moveHighlight(1);
    controller.moveHighlight(1);
    expect(write).not.toHaveBeenCalled();
    expect(rec.last()).toMatchObject({
      current: "light",
      highlight: "system",
      write: "idle",
    });
  });

  it("commits only on explicit activation and marks the attempted theme Pending", async () => {
    const rec = recorder();
    const pending = deferred<MenuThemeSettings>();
    const write = vi.fn(() => pending.promise);
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write,
    });
    await controller.open();
    const committed = controller.commit("night-quickthorn");
    expect(write).toHaveBeenCalledWith("night-quickthorn");
    expect(rec.last()).toMatchObject({
      write: "saving",
      current: "light",
      pending: "night-quickthorn",
      highlight: "night-quickthorn",
      status: savingThemeStatus("night-quickthorn", "light", "standard"),
    });
    pending.resolve({ theme: "night-quickthorn" });
    await committed;
    expect(rec.last()).toMatchObject({
      write: "idle",
      current: "night-quickthorn",
      highlight: "night-quickthorn",
      pending: null,
      status: null,
    });
  });

  it("serializes writes: a second commit while saving is ignored", async () => {
    const rec = recorder();
    const first = deferred<MenuThemeSettings>();
    const write = vi.fn(() => first.promise);
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write,
    });
    await controller.open();
    const saving = controller.commit("night-quickthorn");
    await controller.commit("dark");
    expect(write).toHaveBeenCalledTimes(1);
    first.resolve({ theme: "night-quickthorn" });
    await saving;
    expect(rec.last().current).toBe("night-quickthorn");
  });

  it("keeps the previous theme on refusal and retries that exact value", async () => {
    const rec = recorder();
    const write = vi
      .fn()
      .mockRejectedValueOnce(new Error("refused"))
      .mockResolvedValueOnce({ theme: "night-quickthorn" });
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write,
    });
    await controller.open();
    await controller.commit("night-quickthorn");
    expect(rec.last()).toMatchObject({
      write: "save-error",
      current: "light",
      pending: "night-quickthorn",
      saveError: saveThemeErrorCopy("night-quickthorn", "standard"),
    });
    await controller.retry();
    expect(write).toHaveBeenNthCalledWith(2, "night-quickthorn");
    expect(rec.last().current).toBe("night-quickthorn");
    expect(rec.last().write).toBe("idle");
  });

  it("names the themes in the stored style, and follows it when a write reads a new one", async () => {
    const rec = recorder();
    const write = vi.fn()
      .mockRejectedValueOnce(new Error("refused"))
      .mockResolvedValueOnce({ theme: "dark", background: "standard", system_dark_theme: "night-quickthorn" });
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light", background: "modern" }),
      write,
    });
    await controller.open();
    expect(rec.last().background).toBe("modern");
    const saving = controller.commit("dark");
    expect(rec.last().status).toBe("Saving Carbon… Porcelain stays active until saved.");
    await saving;
    expect(rec.last().saveError).toBe("Could not save Carbon. Your previous theme is still active.");
    await controller.retry();
    expect(rec.last()).toMatchObject({
      current: "dark", background: "standard", systemDarkTheme: "night-quickthorn", write: "idle", saveError: null,
    });
  });

  it("keeps System as the stored choice after a successful write", async () => {
    const rec = recorder();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write: async (theme) => ({ theme }),
    });
    await controller.open();
    await controller.commit("system");
    expect(rec.last()).toMatchObject({
      write: "idle",
      current: "system",
      highlight: "system",
      pending: null,
    });
  });

  it("does not cancel a write on close and reports a late failure to the shell", async () => {
    const rec = recorder();
    const pending = deferred<MenuThemeSettings>();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => ({ theme: "light" }),
      write: () => pending.promise,
    });
    await controller.open();
    const saving = controller.commit("night-quickthorn");
    controller.close();
    expect(controller.panelOpen()).toBe(false);
    pending.reject(new Error("late"));
    await saving;
    await flush();
    expect(rec.late).toEqual([saveThemeErrorCopy("night-quickthorn", "standard")]);
    expect(rec.last().current).toBe("light");
  });

  it("ignores a stale read that settles after a newer open", async () => {
    const rec = recorder();
    const first = deferred<MenuThemeSettings>();
    const second = deferred<MenuThemeSettings>();
    let calls = 0;
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: () => {
        calls += 1;
        return calls === 1 ? first.promise : second.promise;
      },
      write: vi.fn(),
    });
    const firstOpen = controller.open();
    const secondOpen = controller.open();
    first.resolve({ theme: "dark" });
    await firstOpen;
    expect(rec.last().current).toBeNull();
    second.resolve({ theme: "light" });
    await secondOpen;
    expect(rec.last().current).toBe("light");
  });

  it("retry after a failed read loads again", async () => {
    const rec = recorder();
    const write = vi.fn();
    let shouldFail = true;
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: () => (shouldFail ? Promise.reject(new Error("no")) : Promise.resolve({ theme: "system" })),
      write,
    });
    await controller.open();
    expect(rec.last().read).toBe("read-error");
    shouldFail = false;
    await controller.retry();
    expect(rec.last()).toMatchObject({ read: "ready", current: "system" });
    expect(write).not.toHaveBeenCalled();
  });
});
