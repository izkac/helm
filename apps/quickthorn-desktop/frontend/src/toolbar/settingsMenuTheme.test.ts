import { describe, expect, it, vi } from "vitest";

import type { ThemeChoice } from "../generated/api";
import { THEME_OPTIONS } from "../overlays/appearance";
import {
  LOADING_THEME_COPY,
  LOAD_THEME_ERROR_COPY,
  MENU_THEME_OPTIONS,
  SettingsMenuThemeController,
  menuThemeIdsMatchAppearance,
  saveThemeErrorCopy,
  savingThemeDetail,
  savingThemeHeadline,
  savingThemeStatus,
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
  it("lists Daylight, Night Quickthorn, System and Dark in the pictured order", () => {
    expect(MENU_THEME_OPTIONS.map((option) => option.id)).toEqual([
      "light",
      "night-quickthorn",
      "system",
      "dark",
    ]);
    expect(MENU_THEME_OPTIONS.map((option) => option.label)).toEqual([
      "Daylight",
      "Night Quickthorn",
      "System",
      "Dark",
    ]);
    expect(MENU_THEME_OPTIONS.find((option) => option.id === "system")?.subtitle).toBe(
      "Match your device",
    );
  });

  // UX-29: the two dark themes looked like duplicates; each row now says
  // what sets it apart.
  it("describes every theme in one distinct line", () => {
    const subtitles = MENU_THEME_OPTIONS.map((option) => option.subtitle);
    expect(subtitles.every((subtitle) => subtitle != null && subtitle.length > 0)).toBe(true);
    expect(new Set(subtitles).size).toBe(subtitles.length);
    expect(MENU_THEME_OPTIONS.find((option) => option.id === "night-quickthorn")?.subtitle).toMatch(/navy/i);
    expect(MENU_THEME_OPTIONS.find((option) => option.id === "dark")?.subtitle).toMatch(/neutral/i);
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
    expect(savingThemeHeadline("night-quickthorn")).toBe("Saving Night Quickthorn…");
    expect(savingThemeDetail("light")).toBe("Daylight stays active until saved.");
    expect(savingThemeStatus("night-quickthorn", "light")).toBe(
      "Saving Night Quickthorn… Daylight stays active until saved.",
    );
  });
});

describe("SettingsMenuThemeController", () => {
  it("shows loading with no guessed selection, then the stored value", async () => {
    const rec = recorder();
    const pending = deferred<ThemeChoice>();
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
    pending.resolve("light");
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
    const write = vi.fn(async (theme: ThemeChoice) => theme);
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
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
    const pending = deferred<ThemeChoice>();
    const write = vi.fn(() => pending.promise);
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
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
      status: savingThemeStatus("night-quickthorn", "light"),
    });
    pending.resolve("night-quickthorn");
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
    const first = deferred<ThemeChoice>();
    const write = vi.fn(() => first.promise);
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
      write,
    });
    await controller.open();
    const saving = controller.commit("night-quickthorn");
    await controller.commit("dark");
    expect(write).toHaveBeenCalledTimes(1);
    first.resolve("night-quickthorn");
    await saving;
    expect(rec.last().current).toBe("night-quickthorn");
  });

  it("keeps the previous theme on refusal and retries that exact value", async () => {
    const rec = recorder();
    const write = vi
      .fn()
      .mockRejectedValueOnce(new Error("refused"))
      .mockResolvedValueOnce("night-quickthorn");
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
      write,
    });
    await controller.open();
    await controller.commit("night-quickthorn");
    expect(rec.last()).toMatchObject({
      write: "save-error",
      current: "light",
      pending: "night-quickthorn",
      saveError: saveThemeErrorCopy("night-quickthorn"),
    });
    await controller.retry();
    expect(write).toHaveBeenNthCalledWith(2, "night-quickthorn");
    expect(rec.last().current).toBe("night-quickthorn");
    expect(rec.last().write).toBe("idle");
  });

  it("keeps System as the stored choice after a successful write", async () => {
    const rec = recorder();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
      write: async (theme) => theme,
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
    const pending = deferred<ThemeChoice>();
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: async () => "light",
      write: () => pending.promise,
    });
    await controller.open();
    const saving = controller.commit("night-quickthorn");
    controller.close();
    expect(controller.panelOpen()).toBe(false);
    pending.reject(new Error("late"));
    await saving;
    await flush();
    expect(rec.late).toEqual([saveThemeErrorCopy("night-quickthorn")]);
    expect(rec.last().current).toBe("light");
  });

  it("ignores a stale read that settles after a newer open", async () => {
    const rec = recorder();
    const first = deferred<ThemeChoice>();
    const second = deferred<ThemeChoice>();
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
    first.resolve("dark");
    await firstOpen;
    expect(rec.last().current).toBeNull();
    second.resolve("light");
    await secondOpen;
    expect(rec.last().current).toBe("light");
  });

  it("retry after a failed read loads again", async () => {
    const rec = recorder();
    const write = vi.fn();
    let shouldFail = true;
    const controller = new SettingsMenuThemeController(rec.callbacks, {
      load: () => (shouldFail ? Promise.reject(new Error("no")) : Promise.resolve("system")),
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
