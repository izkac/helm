import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { chordFromEvent, type KeyEventLike } from "./chord";

function press(key: string, mods: Partial<KeyEventLike> = {}): KeyEventLike {
  return { key, ctrlKey: false, altKey: false, shiftKey: false, ...mods };
}

describe("transcribing a key event", () => {
  it("retains Meta after the existing modifiers", () => {
    expect(chordFromEvent(press("h", { metaKey: true }))).toBe("Meta+H");
    expect(chordFromEvent(press("H", { ctrlKey: true, altKey: true, shiftKey: true, metaKey: true }))).toBe("Ctrl+Alt+Shift+Meta+H");
    expect(chordFromEvent(press("Meta", { metaKey: true }))).toBeNull();
  });
  /**
   * The §7.1 bindings a TC user reaches for first, spelled the way
   * `quickthorn_core::keymap::chord` spells them. If any of these transcribes
   * wrongly the key silently does nothing, which is indistinguishable from
   * an unbound key and therefore very hard to notice.
   */
  it.each([
    ["ArrowUp", {}, "Up"],
    ["ArrowDown", {}, "Down"],
    ["PageUp", { ctrlKey: true }, "Ctrl+PgUp"],
    ["PageDown", { ctrlKey: true }, "Ctrl+PgDn"],
    ["Enter", {}, "Enter"],
    ["Backspace", {}, "Backspace"],
    ["Tab", {}, "Tab"],
    ["Insert", {}, "Insert"],
    ["Home", {}, "Home"],
    ["End", {}, "End"],
    ["F1", { altKey: true }, "Alt+F1"],
    ["F12", {}, "F12"],
    ["t", { ctrlKey: true }, "Ctrl+T"],
    ["a", { ctrlKey: true }, "Ctrl+A"],
    ["\\", { ctrlKey: true }, "Ctrl+\\"],
    ["<", { ctrlKey: true }, "Ctrl+<"],
    [" ", {}, "Space"],
  ])("%s%o becomes %s", (key, mods, expected) => {
    expect(chordFromEvent(press(key, mods))).toBe(expected);
  });

  /**
   * UX audit 2026-11-17 K1: a bare Escape in a pane reached core as "Escape",
   * which core's grammar cannot parse, and the status bar showed "invalid key
   * chord `Escape`". A key core has no name for is not a chord at all.
   */
  it.each(["Escape", "Esc", "ContextMenu", "F13", "Pause", "MediaPlayPause", "Unidentified", "Dead"])(
    "%s has no core name and is not a chord",
    (key) => {
      expect(chordFromEvent(press(key))).toBeNull();
      expect(chordFromEvent(press(key, { ctrlKey: true }))).toBeNull();
    },
  );

  // UX-29: Ctrl+, opens Settings. Core spells the key `Comma` because a
  // literal `,` separates chord sequences ("Ctrl+," would not parse).
  it("names the comma key the way core spells it", () => {
    expect(chordFromEvent(press(",", { ctrlKey: true }))).toBe("Ctrl+Comma");
  });

  it.each([
    ["Backslash", "ž", "Ctrl+\\"],
    ["Backslash", "#", "Ctrl+\\"],
    ["Equal", "+", "Ctrl+Equal"],
    ["Backquote", "Dead", "Ctrl+`"],
    ["Comma", ";", "Ctrl+Comma"],
  ])("reads Ctrl plus the %s key by position when the layout types %s", (code, key, expected) => {
    expect(chordFromEvent({ ...press(key, { ctrlKey: true }), code })).toBe(expected);
  });

  it("keeps layout characters for plain typing, AltGr and letters", () => {
    expect(chordFromEvent({ ...press("ž"), code: "Backslash" })).toBe("Ž");
    expect(chordFromEvent({ ...press("Dead"), code: "Backquote" })).toBeNull();
    expect(chordFromEvent({ ...press("Dead", { ctrlKey: true, altKey: true }), code: "Backquote" })).toBeNull();
    expect(chordFromEvent({ ...press("w", { ctrlKey: true }), code: "Comma" })).toBe("Ctrl+W");
  });

  it("names the numeric pad by physical code, not by character", () => {
    // `NumpadAdd` and the `+` above a QWERTY row produce the same `key`, and
    // core binds only the pad one (`select.pattern`).
    expect(chordFromEvent({ ...press("+"), code: "NumpadAdd" })).toBe("Num +");
    expect(chordFromEvent({ ...press("-"), code: "NumpadSubtract" })).toBe("Num -");
    expect(chordFromEvent({ ...press("*"), code: "NumpadMultiply" })).toBe("Num *");
  });

  it("orders modifiers canonically", () => {
    expect(
      chordFromEvent(press("C", { ctrlKey: true, altKey: true, shiftKey: true })),
    ).toBe("Ctrl+Alt+Shift+C");
  });

  /**
   * A bare modifier is not a chord. Without this, holding Ctrl on the way to
   * `Ctrl+PgUp` fires a resolution query per keydown repeat — a burst of
   * round trips before the real chord even arrives.
   */
  it.each(["Control", "Shift", "Alt", "Meta", "CapsLock"])(
    "ignores the bare modifier %s",
    (key) => {
      expect(chordFromEvent(press(key, { ctrlKey: true }))).toBeNull();
    },
  );

  /**
   * Shift is a modifier for named keys and for letters, but not for a
   * character it already produced: `Shift+/` arrives as `?`, and emitting
   * "Shift+?" would be a chord core cannot parse and no keymap contains.
   */
  it("does not add Shift to a character that already reflects it", () => {
    // `?` is what Shift+/ produced; the shift is spent.
    expect(chordFromEvent(press("?", { shiftKey: true }))).toBe("?");
    // A named key and a letter both keep Shift as a real modifier.
    expect(chordFromEvent(press("Tab", { shiftKey: true }))).toBe("Shift+Tab");
    expect(chordFromEvent(press("A", { shiftKey: true }))).toBe("Shift+A");
  });

  it("uppercases a character key the way core does", () => {
    expect(chordFromEvent(press("t", { ctrlKey: true }))).toBe(
      chordFromEvent(press("T", { ctrlKey: true })),
    );
  });
});

/**
 * The structural guard for task 5.4.
 *
 * Transcription (key → name) is unavoidable at any frontend boundary.
 * Mapping (key → command) is what must live in core, and a table of command
 * ids appearing here is exactly how it would start. Reading the directory's
 * source is the only way to state that as a test — behaviour cannot
 * distinguish "asked core and got `nav.parent`" from "looked up `nav.parent`
 * locally and asked core to run it".
 */
describe("the key layer maps no keys to commands", () => {
  // `URL.pathname` on Windows is `/D:/…`, which `readdirSync` then treats as
  // relative to the current drive and looks for `D:\D:\…`. `fileURLToPath`
  // is the platform-correct conversion (same failure mode as Node's own docs
  // warn about).
  const dir = fileURLToPath(new URL(".", import.meta.url));

  function sourceFiles(): string[] {
    return readdirSync(dir)
      .filter((name) => name.endsWith(".ts") && !name.endsWith(".test.ts"))
      .map((name) => join(dir, name));
  }

  it("contains no command ids", () => {
    // The registry's namespaces. A frontend naming any of them is deciding
    // what a key means.
    const namespaces = [
      "nav.",
      "cursor.",
      "select.",
      "tab.",
      "panel.",
      "view.",
      "palette.",
      "hotlist.",
    ];
    for (const file of sourceFiles()) {
      const source = readFileSync(file, "utf8");
      const code = source
        .split("\n")
        .filter((line) => {
          const t = line.trim();
          return !t.startsWith("*") && !t.startsWith("//") && !t.startsWith("/*");
        })
        .join("\n");
      for (const ns of namespaces) {
        expect(code, `${file} names the command namespace ${ns}`).not.toContain(`"${ns}`);
      }
    }
  });

  it("has source to inspect, so the guard cannot pass vacuously", () => {
    expect(sourceFiles().length).toBeGreaterThan(0);
  });
});
