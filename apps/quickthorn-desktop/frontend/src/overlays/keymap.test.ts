import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CommandInfo, KeymapPreset, SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  CAPTURE_EXCLUDED_KEYS,
  clampKeymapIndex,
  formatDisplacedNotice,
  formatKeymapBindings,
  formatRebindNotice,
  KEYMAP_PRESET_OPTIONS,
  keymapPresetIndex,
  KeymapEditorController,
  loadKeymapCommands,
  loadKeymapPreset,
  rebindChord,
  resetKeymapChord,
  selectKeymapPreset,
  unbindChord,
} = await import("./keymap");

function command(
  id: string,
  bindings: string[],
  overrides: Partial<CommandInfo> = {},
): CommandInfo {
  return {
    id,
    title: overrides.title ?? id,
    category: overrides.category ?? "Navigation",
    bindings,
    args_schema: overrides.args_schema ?? {},
  };
}

function settingsFixture(preset: KeymapPreset): SettingsSnapshot {
  return {
    ui: { first_run_seen: true, theme: "system" },
    keymap: { preset },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
});

describe("CAPTURE_EXCLUDED_KEYS", () => {
  it("excludes exactly Escape — every further exclusion is a chord the GUI could never bind", () => {
    expect([...CAPTURE_EXCLUDED_KEYS]).toEqual(["Escape"]);
  });
});

describe("clampKeymapIndex", () => {
  it("clamps like the other overlays' index helpers", () => {
    expect(clampKeymapIndex(99, 5)).toBe(4);
    expect(clampKeymapIndex(-1, 5)).toBe(0);
    expect(clampKeymapIndex(0, 0)).toBe(0);
    expect(clampKeymapIndex(2, 5)).toBe(2);
  });
});

describe("KEYMAP_PRESET_OPTIONS", () => {
  it("has no duplicate ids and no blank label", () => {
    const ids = KEYMAP_PRESET_OPTIONS.map((o) => o.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const option of KEYMAP_PRESET_OPTIONS) {
      expect(option.label.length).toBeGreaterThan(0);
    }
  });

  it("keymapPresetIndex finds each preset at its own position, not always 0", () => {
    // Discriminating: the two presets must land on DIFFERENT indices, or a
    // `return 0` stub would pass.
    const first = keymapPresetIndex("quickthorn-default");
    const second = keymapPresetIndex("vanilla-tc");
    expect(first).not.toBe(second);
    expect(KEYMAP_PRESET_OPTIONS[first]!.id).toBe("quickthorn-default");
    expect(KEYMAP_PRESET_OPTIONS[second]!.id).toBe("vanilla-tc");
  });
});

describe("formatKeymapBindings", () => {
  it("names EVERY chord a command is bound at, not one representative", () => {
    // Discriminating: two distinct chords, and the assertion names the
    // second — reporting only `bindings[0]` (the single-binding gap
    // `CommandInfo.bindings` exists to close) would fail here.
    const label = formatKeymapBindings(["Backspace", "Ctrl+PgUp"]);
    expect(label).toContain("Backspace");
    expect(label).toContain("Ctrl+PgUp");
  });

  it("says so when a command is bound at nothing", () => {
    expect(formatKeymapBindings([])).toMatch(/unbound/i);
  });
});

describe("formatDisplacedNotice", () => {
  it("names every command the chord no longer reaches — the multi-victim case", () => {
    // One binding can shadow several longer sequences, so the notice must
    // carry all of them; naming only the first hides the rest.
    const notice = formatDisplacedNotice(["nav.parent", "tab.close", "view.open"]);
    expect(notice).toContain("nav.parent");
    expect(notice).toContain("tab.close");
    expect(notice).toContain("view.open");
  });

  it("is null when nothing was displaced, so no notice is rendered", () => {
    expect(formatDisplacedNotice([])).toBeNull();
  });
});

describe("formatRebindNotice", () => {
  /**
   * Capture records ONE chord (see `keymap.ts`'s header for that decision),
   * so the notice must name the chord that was actually recorded — a user
   * who typed `Ctrl+K, Ctrl+S` intending a sequence has to be able to see
   * that `Ctrl+K` alone is what got bound, rather than discover it later at
   * keypress time.
   */
  it("names the chord that was actually recorded and the command it now reaches", () => {
    const notice = formatRebindNotice("Ctrl+K", "Open viewer", []);
    expect(notice).toContain("Ctrl+K");
    expect(notice).toContain("Open viewer");
  });

  it("carries every displaced command alongside it", () => {
    const notice = formatRebindNotice("Ctrl+K", "Open viewer", ["view.hex", "tab.close"]);
    expect(notice).toContain("Ctrl+K");
    expect(notice).toContain("view.hex");
    expect(notice).toContain("tab.close");
  });
});

describe("loadKeymapCommands", () => {
  it("queries Query::Commands with the trimmed filter, null when blank", async () => {
    queryMock.mockResolvedValueOnce({ Commands: [command("nav.parent", ["Backspace"])] });
    const result = await loadKeymapCommands("  nav  ");
    expect(queryMock).toHaveBeenCalledWith({ Commands: { query: "nav" } });
    expect(result).toEqual([command("nav.parent", ["Backspace"])]);

    queryMock.mockResolvedValueOnce({ Commands: [] });
    await loadKeymapCommands("   ");
    expect(queryMock).toHaveBeenLastCalledWith({ Commands: { query: null } });
  });
});

describe("rebindChord", () => {
  it("dispatches RebindKey and returns the FULL displaced list, not a truncated one", async () => {
    // Discriminating: two victims, distinct ids — a bug that reported only
    // the first (or a boolean) would fail this.
    dispatchMock.mockResolvedValueOnce({
      KeymapRebound: { displaced: ["nav.parent", "nav.history_back"] },
    });

    const result = await rebindChord("Ctrl+Q", "file.open");

    expect(dispatchMock).toHaveBeenCalledWith({
      RebindKey: { chord: "Ctrl+Q", command: "file.open" },
    });
    expect(result.displaced).toEqual(["nav.parent", "nav.history_back"]);
  });

  it("propagates a refusal rather than swallowing it", async () => {
    dispatchMock.mockRejectedValueOnce(new Error("not a valid chord"));
    await expect(rebindChord("NotAChord", "file.open")).rejects.toThrow(/not a valid chord/);
  });
});

describe("unbindChord / resetKeymapChord", () => {
  it("unbindChord dispatches UnbindKey with the chord", async () => {
    dispatchMock.mockResolvedValueOnce(null);
    await unbindChord("Ctrl+Q");
    expect(dispatchMock).toHaveBeenCalledWith({ UnbindKey: { chord: "Ctrl+Q" } });
  });

  it("resetKeymapChord(chord) dispatches ResetKeymap with that one chord", async () => {
    dispatchMock.mockResolvedValueOnce(null);
    await resetKeymapChord("Ctrl+Q");
    expect(dispatchMock).toHaveBeenCalledWith({ ResetKeymap: { chord: "Ctrl+Q" } });
  });

  it("resetKeymapChord(null) dispatches ResetKeymap with no chord — reset-all", async () => {
    dispatchMock.mockResolvedValueOnce(null);
    await resetKeymapChord(null);
    expect(dispatchMock).toHaveBeenCalledWith({ ResetKeymap: { chord: null } });
  });
});

describe("loadKeymapPreset / selectKeymapPreset", () => {
  it("loadKeymapPreset returns Query::Settings' keymap.preset, not a hardcoded default", async () => {
    // Discriminating: "vanilla-tc" is not the schema default ("quickthorn-default").
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("vanilla-tc") });
    expect(await loadKeymapPreset()).toBe("vanilla-tc");
  });

  it("selectKeymapPreset dispatches UpdateSettings and returns what the store actually holds, not the requested value", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("quickthorn-default") });
    const persisted = await selectKeymapPreset("vanilla-tc");
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { preset: "vanilla-tc" } });
    expect(persisted).toBe("quickthorn-default");
    expect(persisted).not.toBe("vanilla-tc");
  });
});

/** Records what `KeymapEditorController` reports through its callbacks. */
function recordCallbacks() {
  let commands: readonly CommandInfo[] = [];
  let highlightIndex = 0;
  let armed = false;
  let resetAllArmed = false;
  let displaced: readonly string[] | null = null;
  let boundChord: string | null = null;
  let error: string | null = null;
  let presetHighlightIndex = -1;
  let presetApplied: KeymapPreset | null = null;
  return {
    commands: () => commands,
    highlightIndex: () => highlightIndex,
    armed: () => armed,
    resetAllArmed: () => resetAllArmed,
    displaced: () => displaced,
    boundChord: () => boundChord,
    error: () => error,
    presetHighlightIndex: () => presetHighlightIndex,
    presetApplied: () => presetApplied,
    callbacks: {
      onPresetHighlightChange: (i: number) => {
        presetHighlightIndex = i;
      },
      onPresetApplied: (p: KeymapPreset) => {
        presetApplied = p;
      },
      onCommandsChange: (c: readonly CommandInfo[]) => {
        commands = c;
      },
      onHighlightChange: (i: number) => {
        highlightIndex = i;
      },
      onArmedChange: (a: boolean) => {
        armed = a;
      },
      onResetAllArmedChange: (a: boolean) => {
        resetAllArmed = a;
      },
      onRebound: (c: string, d: readonly string[]) => {
        boundChord = c;
        displaced = d;
      },
      onError: (message: string | null) => {
        error = message;
      },
    },
  };
}

describe("KeymapEditorController", () => {
  it("setQuery loads the filtered list and seeds a synchronous highlight at 0", async () => {
    const fixture = [command("nav.parent", ["Backspace"]), command("nav.child", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);

    await controller.setQuery("nav");

    expect(queryMock).toHaveBeenCalledWith({ Commands: { query: "nav" } });
    expect(recorder.commands()).toEqual(fixture);
    expect(recorder.highlightIndex()).toBe(0);
  });

  it("keeps the filtered list when the first, unfiltered load answers last", async () => {
    const all = [command("ui.settings_open", []), command("nav.parent", []), command("view.open", ["F3"])];
    let answerAll: (value: unknown) => void = () => {};
    queryMock.mockReturnValueOnce(new Promise((resolve) => { answerAll = resolve; }));
    queryMock.mockResolvedValueOnce({ Commands: [all[2]] });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);

    const first = controller.setQuery("");
    await controller.setQuery("view.open");
    answerAll({ Commands: all });
    await first;

    expect(recorder.commands().map((row) => row.id)).toEqual(["view.open"]);
    expect(controller.highlightedCommand()?.id).toBe("view.open");
    expect(controller.totalCommands()).toBe(3);
  });

  it("three ArrowDown moves fired back-to-back land on index 2 of 3, never a stale/lost index", async () => {
    const fixture = [command("a", []), command("b", []), command("c", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.move(1);
    controller.move(1);
    // Discriminating: a third move would overshoot to index 3 if not
    // clamped, or land on 1 if any of the three silently dropped.
    expect(recorder.highlightIndex()).toBe(2);
    controller.move(1);
    expect(recorder.highlightIndex()).toBe(2); // clamped at the last row
  });

  it("select() moves the highlight to a clicked row synchronously, clamped to the list", async () => {
    const fixture = [command("a", []), command("b", []), command("c", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.select(2);
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.highlightIndex()).toBe(2);
    expect(controller.highlightedCommand()).toEqual(fixture[2]);
    controller.select(99);
    expect(controller.highlightIndex()).toBe(2);
  });

  it("select() does nothing while armed, same as move()", async () => {
    const fixture = [command("a", []), command("b", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.arm();
    controller.select(1);
    expect(controller.highlightIndex()).toBe(0);
  });

  it("move() does nothing while armed — arrow keys become capturable chords, not list navigation", async () => {
    const fixture = [command("a", []), command("b", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.arm();
    controller.move(1);
    expect(recorder.highlightIndex()).toBe(0);
  });

  it("Escape while armed disarms without transcribing or dispatching anything", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.arm();
    expect(recorder.armed()).toBe(true);
    await controller.captureKeydown({
      key: "Escape",
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
    });

    expect(recorder.armed()).toBe(false);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("a bare modifier keeps the field armed and dispatches nothing", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.arm();
    await controller.captureKeydown({
      key: "Control",
      ctrlKey: true,
      altKey: false,
      shiftKey: false,
    });

    expect(recorder.armed()).toBe(true);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  /**
   * The central guard for task 5.2: an armed field must transcribe with
   * `keys/chord.ts` and dispatch `RebindKey` ONLY — it must never feed
   * `ChordResolver` (never call `query({ResolveChord})`) and must never
   * execute the command the pressed chord currently reaches (never call
   * `dispatch({Execute})`).
   *
   * `other.command` is armed; `Ctrl+Q` is pressed, which the fixture binds
   * to `nav.parent` — a real, different command. If capture reused
   * `ChordResolver` "just for parsing" it would resolve `Ctrl+Q` to
   * `nav.parent` and (per `ChordResolver.feed`) `execute` it.
   */
  it("an armed field does not execute the chord's current command, and never feeds ChordResolver", async () => {
    const fixture = [command("nav.parent", ["Ctrl+Q"]), command("other.command", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    // If capture were to (wrongly) feed the resolver, this is what it would
    // resolve to — present so a regression has something wrong to reach.
    queryMock.mockResolvedValueOnce({
      ChordResolution: { Command: { id: "nav.parent" } },
    });
    dispatchMock.mockResolvedValueOnce({ KeymapRebound: { displaced: [] } });
    // Second Commands query is the post-rebind reload.
    queryMock.mockResolvedValueOnce({ Commands: fixture });

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.move(1); // highlight "other.command"
    controller.arm();

    await controller.captureKeydown({
      key: "q",
      ctrlKey: true,
      altKey: false,
      shiftKey: false,
    });

    // The real command that chord currently reaches must not have executed.
    expect(dispatchMock).not.toHaveBeenCalledWith({
      Execute: expect.objectContaining({ id: "nav.parent" }),
    });
    // Nothing in this flow may have asked core to resolve the chord — the
    // resolver's own `feed` cannot be spied on usefully here (the controller
    // would construct its own instance, not this test's), so the wire call
    // it would make is what this asserts, and the structural guard at the
    // bottom of this file forbids the import outright.
    for (const call of queryMock.mock.calls) {
      expect(call[0]).not.toHaveProperty("ResolveChord");
    }
    // What SHOULD have happened: the raw chord was transcribed and bound
    // to the armed command, nothing else.
    expect(dispatchMock).toHaveBeenCalledWith({
      RebindKey: { chord: "Ctrl+Q", command: "other.command" },
    });
  });

  it("a successful rebind reports every displaced command and reloads to show the new chord, not the shipped default", async () => {
    const before = [command("target.command", []), command("nav.parent", ["Ctrl+Q"])];
    const after = [command("target.command", ["Ctrl+Q"]), command("nav.parent", [])];
    queryMock.mockResolvedValueOnce({ Commands: before });
    dispatchMock.mockResolvedValueOnce({
      KeymapRebound: { displaced: ["nav.parent", "nav.other_victim"] },
    });
    queryMock.mockResolvedValueOnce({ Commands: after });

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.arm(); // highlight 0 = target.command

    await controller.captureKeydown({
      key: "q",
      ctrlKey: true,
      altKey: false,
      shiftKey: false,
    });

    expect(recorder.displaced()).toEqual(["nav.parent", "nav.other_victim"]);
    // The chord that was actually recorded travels with the outcome — the
    // editor records ONE chord, so it must be able to say which.
    expect(recorder.boundChord()).toBe("Ctrl+Q");
    // Discriminating: the list now reflects the REBOUND chord, not the
    // pre-rebind snapshot the test started with.
    expect(recorder.commands()).toEqual(after);
    expect(recorder.commands()).not.toEqual(before);
  });

  it.each([
    ["an unparseable chord", "not a chord core can parse"],
    ["an unknown command id", "no such command is registered"],
    ["a command that needs arguments", "requires arguments a bare chord cannot supply"],
    ["a chord shadowed by a bound shorter prefix", "already bound to a shorter prefix"],
  ])("surfaces the refusal reason for %s, leaving the binding unchanged", async (_label, reason) => {
    const fixture = [command("target.command", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    dispatchMock.mockRejectedValueOnce(new Error(reason));

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.arm();
    const queryCallsBefore = queryMock.mock.calls.length;

    await controller.captureKeydown({
      key: "q",
      ctrlKey: true,
      altKey: false,
      shiftKey: false,
    });

    expect(recorder.error()).toMatch(reason);
    expect(recorder.displaced()).toBeNull();
    // Swallowing-into-"failed" would still show *some* generic message; this
    // asserts the actual reason text survived to the callback verbatim.
    expect(recorder.error()).toBe(reason);
    // No reload was attempted after a refusal — nothing changed to reflect.
    expect(queryMock.mock.calls.length).toBe(queryCallsBefore);
  });

  it("unbind() dispatches UnbindKey and reloads the list", async () => {
    const before = [command("a", ["Ctrl+Q"])];
    const after = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: before });
    dispatchMock.mockResolvedValueOnce(null);
    queryMock.mockResolvedValueOnce({ Commands: after });

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    await controller.unbind("Ctrl+Q");

    expect(dispatchMock).toHaveBeenCalledWith({ UnbindKey: { chord: "Ctrl+Q" } });
    expect(recorder.commands()).toEqual(after);
  });

  it("resetChord() dispatches ResetKeymap for that one chord and reloads", async () => {
    const before = [command("a", ["Ctrl+Q"])];
    const after = [command("a", ["Backspace"])];
    queryMock.mockResolvedValueOnce({ Commands: before });
    dispatchMock.mockResolvedValueOnce(null);
    queryMock.mockResolvedValueOnce({ Commands: after });

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    await controller.resetChord("Ctrl+Q");

    expect(dispatchMock).toHaveBeenCalledWith({ ResetKeymap: { chord: "Ctrl+Q" } });
    expect(recorder.commands()).toEqual(after);
  });

  it("confirmResetAll() without a prior requestResetAll() does nothing", async () => {
    const fixture = [command("a", ["Ctrl+Q"])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    await controller.confirmResetAll();

    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("requestResetAll() then confirmResetAll() dispatches ResetKeymap with no chord and reloads", async () => {
    const before = [command("a", ["Ctrl+Q"])];
    const after = [command("a", ["Backspace"])];
    queryMock.mockResolvedValueOnce({ Commands: before });
    dispatchMock.mockResolvedValueOnce(null);
    queryMock.mockResolvedValueOnce({ Commands: after });

    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.requestResetAll();
    expect(recorder.resetAllArmed()).toBe(true);
    await controller.confirmResetAll();

    expect(dispatchMock).toHaveBeenCalledWith({ ResetKeymap: { chord: null } });
    expect(recorder.resetAllArmed()).toBe(false);
    expect(recorder.commands()).toEqual(after);
  });

  it("cancelResetAll() disarms without dispatching", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    controller.requestResetAll();
    controller.cancelResetAll();
    await controller.confirmResetAll();

    expect(recorder.resetAllArmed()).toBe(false);
    expect(dispatchMock).not.toHaveBeenCalled();
  });

  it("initializePreset seeds the preset highlight from the STORED preset, not a default", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");

    // Discriminating: "vanilla-tc" is not the schema default.
    controller.initializePreset("vanilla-tc");

    expect(controller.presetIndex()).toBe(keymapPresetIndex("vanilla-tc"));
    expect(recorder.presetHighlightIndex()).toBe(keymapPresetIndex("vanilla-tc"));
    expect(controller.presetIndex()).not.toBe(keymapPresetIndex("quickthorn-default"));
  });

  it("movePreset updates the highlight synchronously, before any round trip settles", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");

    // A dispatch that NEVER settles: if the highlight were derived from the
    // applied-preset round trip (the `ThemeListController` defect), it could
    // not have moved at all by the time these assertions run.
    dispatchMock.mockReturnValue(new Promise(() => {}));

    const last = KEYMAP_PRESET_OPTIONS.length - 1;
    controller.movePreset(1);
    expect(controller.presetIndex()).toBe(last);
    expect(recorder.presetHighlightIndex()).toBe(last);
    // Clamped at the end rather than running off it.
    controller.movePreset(1);
    expect(controller.presetIndex()).toBe(last);
    controller.movePreset(-1);
    expect(controller.presetIndex()).toBe(last - 1);
  });

  it("selecting a preset persists it, reports what the store holds, and reloads the listing", async () => {
    const before = [command("nav.parent", ["Backspace"])];
    const after = [command("nav.parent", ["Ctrl+PgUp"])];
    queryMock.mockResolvedValueOnce({ Commands: before });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");

    dispatchMock.mockResolvedValueOnce(null);
    // What the store actually holds after the write.
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("vanilla-tc") });
    // The listing the new preset produces — different chords for the same
    // command, so a stale listing cannot pass.
    queryMock.mockResolvedValueOnce({ Commands: after });

    await controller.selectPreset(keymapPresetIndex("vanilla-tc"));

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { preset: "vanilla-tc" } });
    expect(recorder.presetApplied()).toBe("vanilla-tc");
    expect(recorder.commands()).toEqual(after);
    expect(recorder.commands()).not.toEqual(before);
  });

  it("a refused preset write surfaces its reason and leaves the applied preset alone", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");

    dispatchMock.mockRejectedValueOnce(new Error("`nope` is not a known keymap preset"));

    await controller.selectPreset(keymapPresetIndex("vanilla-tc"));

    expect(recorder.error()).toBe("`nope` is not a known keymap preset");
    expect(recorder.presetApplied()).toBeNull();
  });

  it("Enter on the preset list persists the row the arrows just moved to, not the stored one", async () => {
    // `KeymapSection.tsx` binds Enter to `selectPreset(presetIndex())`, so
    // `presetIndex()` must be the *live* highlight. A version answering the
    // last-stored index instead would re-persist the preset already in
    // effect and silently discard the ArrowDown — the same stale-read defect
    // as the theme picker's, one adapter over.
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");

    // A dispatch that never settles: nothing can update the stored value
    // behind the highlight while these assertions run.
    dispatchMock.mockReturnValue(new Promise(() => {}));
    controller.movePreset(1);
    void controller.selectPreset(controller.presetIndex());

    // Discriminating: "vanilla-tc" is the moved-to row, "quickthorn-default" the
    // stored one, and they are different rows.
    expect(dispatchMock).toHaveBeenLastCalledWith({
      UpdateSettings: { preset: "vanilla-tc" },
    });
    expect(controller.presetIndex()).toBe(keymapPresetIndex("vanilla-tc"));
  });

  it("a refused preset write moves the highlight back off the refused row", async () => {
    // The filed defect (task 6.1's own scope): the reason was shown but
    // `#presetIndex` stayed on the refused option, so its row kept
    // `aria-selected={true}` while the `Preset:` line still showed the stored
    // preset — the screen said two different things at once.
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");
    const stored = keymapPresetIndex("quickthorn-default");
    const refused = keymapPresetIndex("vanilla-tc");
    // Discriminating: the refused option is a different row from the stored
    // one, so "stayed put" and "reverted" have distinguishable outcomes.
    expect(refused).not.toBe(stored);

    dispatchMock.mockRejectedValueOnce(new Error("`nope` is not a known keymap preset"));
    await controller.selectPreset(refused);

    expect(controller.presetIndex()).toBe(stored);
    expect(recorder.presetHighlightIndex()).toBe(stored);
  });

  it("settles the preset highlight onto what the store holds, even when that is not what was picked", async () => {
    const fixture = [command("a", [])];
    queryMock.mockResolvedValueOnce({ Commands: fixture });
    const recorder = recordCallbacks();
    const controller = new KeymapEditorController(recorder.callbacks);
    await controller.setQuery("");
    controller.initializePreset("quickthorn-default");

    dispatchMock.mockResolvedValueOnce(null);
    // The store accepted the command but kept the old preset — the write
    // "succeeded" and still did not change anything.
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("quickthorn-default") });
    queryMock.mockResolvedValueOnce({ Commands: fixture });

    await controller.selectPreset(keymapPresetIndex("vanilla-tc"));

    expect(controller.presetIndex()).toBe(keymapPresetIndex("quickthorn-default"));
    expect(recorder.presetHighlightIndex()).toBe(keymapPresetIndex("quickthorn-default"));
    expect(recorder.presetApplied()).toBe("quickthorn-default");
  });
});

/**
 * The structural guard for task 5.2, in the shape `keys/chord.test.ts` already
 * uses for "the key layer maps no keys to commands".
 *
 * Behaviour alone cannot see the difference between "transcribed the event and
 * dispatched a rebind" and "transcribed the event, ALSO fed the resolver, and
 * happened to discard the result" in every future edit of the `.tsx` — which
 * `vitest`'s node environment cannot render at all. Reading the source is the
 * only way to state the rule for both files at once.
 */
describe("the keymap editor never resolves or executes what it captures", () => {
  const dir = fileURLToPath(new URL(".", import.meta.url));

  function sourceName(file: string): string | undefined {
    return file.split(/[\\/]/).pop();
  }

  function editorSources(): string[] {
    return readdirSync(dir)
      .filter(
        (name) =>
          (name === "keymap.ts" || name === "KeymapSection.tsx") && !name.endsWith(".test.ts"),
      )
      .map((name) => join(dir, name));
  }

  function code(file: string): string {
    return readFileSync(file, "utf8")
      .split("\n")
      .filter((line) => {
        const t = line.trim();
        return !t.startsWith("*") && !t.startsWith("//") && !t.startsWith("/*");
      })
      .join("\n");
  }

  it("has both sources to inspect, so the guard cannot pass vacuously", () => {
    expect(editorSources().map(sourceName).sort()).toEqual([
      "KeymapSection.tsx",
      "keymap.ts",
    ]);
  });

  it("extracts source names from POSIX and Windows paths", () => {
    expect([
      sourceName("/work/quickthorn/src/overlays/KeymapSection.tsx"),
      sourceName("D:\\a\\quickthorn\\src\\overlays\\KeymapSection.tsx"),
    ]).toEqual(["KeymapSection.tsx", "KeymapSection.tsx"]);
  });

  it.each(["ChordResolver", "ResolveChord", "execute(", "Execute:"])(
    "names %s nowhere",
    (forbidden) => {
      for (const file of editorSources()) {
        expect(code(file), `${file} references ${forbidden}`).not.toContain(forbidden);
      }
    },
  );
});
