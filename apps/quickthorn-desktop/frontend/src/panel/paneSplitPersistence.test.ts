import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import type { SettingsSnapshot } from "../generated/api";
import {
  completePaneSplit,
  createPaneSplitPersistence,
  paneSplitFromSettings,
  persistPaneSplitSetting,
} from "./paneSplitPersistence";
import { DEFAULT_SPLIT_PERCENT } from "./splitter";

function settingsWithPaneSplit(paneSplitPercent: number): SettingsSnapshot {
  return {
    keymap: { preset: "quickthorn-default" },
    panel: { show_hidden: false, sort_direction: "Asc", sort_key: "Name" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
    tools: { editor: "" },
    ui: {
      first_run_seen: false,
      pane_split_percent: paneSplitPercent,
      theme: "system",
    },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
  };
}

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

async function nextTurn(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

describe("paneSplitFromSettings", () => {
  it("uses the typed boot snapshot and falls back only when it is unavailable", () => {
    const persisted = DEFAULT_SPLIT_PERCENT + 11;

    expect(paneSplitFromSettings(settingsWithPaneSplit(persisted))).toBe(
      persisted,
    );
    expect(paneSplitFromSettings(null)).toBe(DEFAULT_SPLIT_PERCENT);
  });
});

describe("createPaneSplitPersistence", () => {
  it("serializes completion writes and reports success only after each resolves", async () => {
    const firstPercent = DEFAULT_SPLIT_PERCENT - 7;
    const secondPercent = DEFAULT_SPLIT_PERCENT + 13;
    const first = deferred<void>();
    const second = deferred<void>();
    const writes: number[] = [];
    const successes: number[] = [];
    const failures: unknown[] = [];
    const controller = createPaneSplitPersistence({
      write(percent) {
        writes.push(percent);
        return writes.length === 1 ? first.promise : second.promise;
      },
      onSuccess: (percent) => successes.push(percent),
      onFailure: (error) => failures.push(error),
    });

    const firstSettled = controller.persist(firstPercent);
    const secondSettled = controller.persist(secondPercent);
    await nextTurn();
    expect(writes).toEqual([firstPercent]);
    expect(successes).toEqual([]);

    first.resolve();
    await firstSettled;
    await nextTurn();
    expect(writes).toEqual([firstPercent, secondPercent]);
    expect(successes).toEqual([firstPercent]);

    second.resolve();
    await secondSettled;
    expect(successes).toEqual([firstPercent, secondPercent]);
    expect(failures).toEqual([]);
  });

  it("settles refusals without false success or blocking the next write", async () => {
    const refusedPercent = DEFAULT_SPLIT_PERCENT - 9;
    const acceptedPercent = DEFAULT_SPLIT_PERCENT + 8;
    const refusal = new Error(
      "settings file is read-only — fix its permissions",
    );
    const first = deferred<void>();
    const second = deferred<void>();
    const writes: number[] = [];
    const successes: number[] = [];
    const failures: unknown[] = [];
    const controller = createPaneSplitPersistence({
      write(percent) {
        writes.push(percent);
        return writes.length === 1 ? first.promise : second.promise;
      },
      onSuccess: (percent) => successes.push(percent),
      onFailure: (error) => failures.push(error),
    });

    const refused = controller.persist(refusedPercent);
    const accepted = controller.persist(acceptedPercent);
    await nextTurn();
    first.reject(refusal);
    await expect(refused).resolves.toBeUndefined();
    await nextTurn();

    expect(failures).toEqual([refusal]);
    expect(successes).toEqual([]);
    expect(writes).toEqual([refusedPercent, acceptedPercent]);

    second.resolve();
    await expect(accepted).resolves.toBeUndefined();
    expect(successes).toEqual([acceptedPercent]);
  });
});

describe("persistPaneSplitSetting", () => {
  it("writes the exact shared field and accepts only an exact re-read", async () => {
    const requested = DEFAULT_SPLIT_PERCENT + 12;
    const patches: Array<{ pane_split_percent: number }> = [];

    await persistPaneSplitSetting(async (patch) => {
      patches.push(patch);
      return settingsWithPaneSplit(requested);
    }, requested);

    expect(patches).toEqual([{ pane_split_percent: requested }]);
  });

  it("rejects a bridge or store mismatch instead of claiming success", async () => {
    const requested = DEFAULT_SPLIT_PERCENT - 6;
    const returned = requested + 3;

    await expect(
      persistPaneSplitSetting(
        async () => settingsWithPaneSplit(returned),
        requested,
      ),
    ).rejects.toThrow(
      `pane split persistence mismatch: requested ${requested}%, store returned ${returned}%`,
    );
  });
});

describe("completePaneSplit", () => {
  it("clears the dedicated error before queuing the exact completion", () => {
    const completed = DEFAULT_SPLIT_PERCENT + 9;
    const events: string[] = [];
    const persistence = {
      persist(percent: number) {
        events.push(`persist:${percent}`);
        return Promise.resolve();
      },
    };

    completePaneSplit(persistence, () => events.push("clear"), completed);

    expect(events).toEqual(["clear", `persist:${completed}`]);
  });
});

describe("desktop splitter production wiring", () => {
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
  const splitterComponent = readFileSync(
    new URL("./PaneSplitter.tsx", import.meta.url),
    "utf8",
  );
  const interaction = readFileSync(
    new URL("./PaneSplitterInteraction.ts", import.meta.url),
    "utf8",
  );

  it("passes the pre-render settings value into App and seeds live geometry from it", () => {
    expect(main).toContain("initialPaneSplitPercent: number");
    expect(main).toContain("createSignal(props.initialPaneSplitPercent)");
    expect(main).toContain(
      "initialPaneSplitPercent={paneSplitFromSettings(settings)}",
    );
    expect(main).not.toMatch(/createSignal\(DEFAULT_SPLIT_PERCENT\)/);
  });

  it("binds persistence only to completion through the shared settings helper", () => {
    expect(main).toMatch(
      /import \{[^}]*\bupdateSettings\b[^}]*\} from "\.\/overlays\/setting-controls"/,
    );
    expect(main).toMatch(
      /write:\s*\(percent\)\s*=>\s*persistPaneSplitSetting\(updateSettings, percent\)/,
    );
    expect(main).toMatch(
      /const completePaneSplit = \(percent: number\)\s*=>\s*completePaneSplitPersistence\(/,
    );
    expect(main).toMatch(/onPreview=\{setLiveSplitPercent\}/);
    expect(main).toMatch(/onComplete=\{completePaneSplit\}/);
    expect(main).not.toMatch(/onPreview=\{[^}]*persist/i);
    expect(splitterComponent).not.toContain("updateSettings");
    expect(interaction).not.toContain("updateSettings");
  });

  it("keeps a dedicated persistent failure hook with no success claim", () => {
    expect(main).toContain("const [paneSplitError, setPaneSplitError]");
    expect(main).toContain('data-pane-split-status="error"');
    expect(main).toContain("Pane layout: {text()}");
    expect(main).not.toMatch(/Pane layout (saved|updated|success)/i);
  });
});
