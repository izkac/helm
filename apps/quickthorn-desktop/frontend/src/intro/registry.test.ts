import { describe, expect, it } from "vitest";

import type { Category, CommandInfo, SettingsSnapshot } from "../generated/api";
import {
  buildDismissalCommand,
  formatBindingsForIntro,
  groupCommandsForIntro,
  hasFunctionKeyBinding,
  introAutorunSucceeded,
  isFunctionKeyBinding,
  shouldShowIntro,
  shouldSuppressChordsForIntro,
} from "./registry";

/** Minimal but shape-complete `CommandInfo` fixture — `args_schema` is
 *  never read by the intro, so an empty object is the honest stand-in. */
function cmd(
  id: string,
  category: Category,
  bindings: readonly string[] = [],
): CommandInfo {
  return { id, title: id, category, bindings: [...bindings], args_schema: {} };
}

function settings(first_run_seen: boolean): SettingsSnapshot {
  return {
    ui: { first_run_seen, theme: "dark" },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

describe("shouldShowIntro", () => {
  it("shows on a snapshot with first_run_seen = false", () => {
    expect(shouldShowIntro(settings(false))).toBe(true);
  });

  it("does not show once first_run_seen = true", () => {
    expect(shouldShowIntro(settings(true))).toBe(false);
  });
});

describe("buildDismissalCommand", () => {
  it("sets first_run_seen: true", () => {
    const command = buildDismissalCommand();
    expect(typeof command).toBe("object");
    expect(command).not.toBeNull();
    if (typeof command === "object" && command !== null && "UpdateSettings" in command) {
      expect(command.UpdateSettings.first_run_seen).toBe(true);
    } else {
      throw new Error("expected an UpdateSettings command");
    }
  });

  it("leaves theme entirely absent — dismissal must not disturb it", () => {
    const command = buildDismissalCommand();
    if (typeof command !== "object" || command === null || !("UpdateSettings" in command)) {
      throw new Error("expected an UpdateSettings command");
    }
    // A discriminating assertion, not ceremony: `"theme" in obj` is true
    // even for `theme: undefined`, so this only passes when the key was
    // never written at all.
    expect(Object.keys(command.UpdateSettings)).toEqual(["first_run_seen"]);
  });
});

describe("introAutorunSucceeded", () => {
  it("succeeds only when a re-queried snapshot shows the flag persisted", () => {
    expect(introAutorunSucceeded(settings(true))).toBe(true);
  });

  it("fails when the re-queried snapshot still shows the flag unset — the write did not land", () => {
    // Discriminating against the bug this function replaces: reporting
    // success from "the dialog closed" (an in-process promise) rather than
    // a fresh disk read. A settings store that silently refused the write
    // (e.g. an unwritable path) still leaves `first_run_seen: false` here.
    expect(introAutorunSucceeded(settings(false))).toBe(false);
  });

  it("fails when the re-query itself could not be answered", () => {
    // Covers both "the requery threw" and "the bridge answered a different
    // query" — main.tsx maps both to `null` before calling this.
    expect(introAutorunSucceeded(null)).toBe(false);
  });
});

describe("shouldSuppressChordsForIntro", () => {
  it("suppresses chords while the intro owns focus", () => {
    expect(shouldSuppressChordsForIntro(true)).toBe(true);
  });

  it("lets chords through once the intro is closed", () => {
    expect(shouldSuppressChordsForIntro(false)).toBe(false);
  });
});

describe("isFunctionKeyBinding / hasFunctionKeyBinding", () => {
  it.each([
    ["F1", true],
    ["F9", true],
    ["F12", true],
    ["Alt+F1", true],
    ["Shift+F6", true],
    ["F13", false],
    ["F0", false],
    ["Ctrl+F", false],
    ["Backspace", false],
    ["Ctrl+PgUp", false],
  ])("%s is a function-key binding: %s", (chord, expected) => {
    expect(isFunctionKeyBinding(chord)).toBe(expected);
  });

  it("is true when any binding in the list is a function key", () => {
    expect(hasFunctionKeyBinding(["Ctrl+PgUp", "F9"])).toBe(true);
  });

  it("is false when no binding is a function key", () => {
    expect(hasFunctionKeyBinding(["Ctrl+PgUp", "Backspace"])).toBe(false);
  });

  it("is false for an unbound command (empty list)", () => {
    expect(hasFunctionKeyBinding([])).toBe(false);
  });
});

describe("formatBindingsForIntro", () => {
  it("joins multiple bindings in the order given", () => {
    expect(formatBindingsForIntro(["Backspace", "Ctrl+PgUp"])).toBe("Backspace, Ctrl+PgUp");
  });

  it("renders a single binding as-is", () => {
    expect(formatBindingsForIntro(["F5"])).toBe("F5");
  });

  it("labels an unbound command instead of rendering a fake binding", () => {
    expect(formatBindingsForIntro([])).toBe("unbound");
  });
});

describe("groupCommandsForIntro", () => {
  it("orders categories by first appearance in the data, not by a hardcoded catalog order", () => {
    // The generated `Category` union lists "Panel" before "Ui" — if the
    // grouping hardcoded that order, this fixture (which sees "Ui" first)
    // would come back ["Panel", "Ui"] instead of the data's own order.
    const commands = [
      cmd("ui.theme_cycle", "Ui"),
      cmd("panel.toggle", "Panel"),
      cmd("ui.another", "Ui"),
    ];
    const groups = groupCommandsForIntro(commands);
    expect(groups.map((g) => g.category)).toEqual(["Ui", "Panel"]);
  });

  it("keeps every command from the input somewhere in the output", () => {
    const commands = [
      cmd("a.one", "File"),
      cmd("b.two", "File"),
      cmd("c.three", "Navigation"),
    ];
    const groups = groupCommandsForIntro(commands);
    const allIds = groups.flatMap((g) => g.commands.map((c) => c.id));
    expect(allIds.sort()).toEqual(["a.one", "b.two", "c.three"]);
  });

  it("surfaces function-key commands first within a category, even when losing candidates sort ahead by id", () => {
    // `aaa_first` sorts ahead of `mid_fkey` by id/alpha and has no F-key
    // binding; `mid_fkey` is the only F-key-bound command here. If
    // prominence were a no-op, `aaa_first` would stay first.
    const commands = [
      cmd("panel.aaa_first", "Panel", ["Ctrl+PgUp"]),
      cmd("panel.mid_fkey", "Panel", ["F3"]),
      cmd("panel.zzz_last", "Panel"),
    ];
    const [group] = groupCommandsForIntro(commands);
    expect(group?.commands.map((c) => c.id)).toEqual([
      "panel.mid_fkey",
      "panel.aaa_first",
      "panel.zzz_last",
    ]);
  });

  it("sinks unbound commands below bound-but-not-F-key commands — a three-way split, not two-way", () => {
    // Input order deliberately puts the unbound command ahead of the bound
    // one. A two-way partition (F-keyed vs. "everything else", preserving
    // input order within the second bucket) would keep that input order and
    // answer [fkey_third, unbound_first, bound_second] — wrong, because it
    // leaves an unpressable command ahead of a pressable one. The correct
    // three-way split (F-keyed, other bound, unbound) reorders the losing
    // pair so bound_second comes first.
    const commands = [
      cmd("nav.unbound_first", "Navigation"),
      cmd("nav.bound_second", "Navigation", ["Ctrl+X"]),
      cmd("nav.fkey_third", "Navigation", ["F9"]),
    ];
    const [group] = groupCommandsForIntro(commands);
    expect(group?.commands.map((c) => c.id)).toEqual([
      "nav.fkey_third",
      "nav.bound_second",
      "nav.unbound_first",
    ]);
  });

  it("preserves an unbound command's empty bindings — never fabricates a chord", () => {
    const commands = [cmd("file.mystery", "File", [])];
    const groups = groupCommandsForIntro(commands);
    expect(groups[0]?.commands[0]?.bindings).toEqual([]);
  });

  it("renders a category the layout did not anticipate as its own group, rather than dropping it", () => {
    // A category value outside today's known set — simulating tomorrow's
    // registry growing a category this component was never updated for.
    const futureCategory = "SomeFutureCategory" as unknown as Category;
    const commands = [cmd("future.thing", futureCategory)];
    const groups = groupCommandsForIntro(commands);
    expect(groups.map((g) => g.category)).toContain(futureCategory);
    expect(groups.find((g) => g.category === futureCategory)?.commands).toHaveLength(1);
  });
});
