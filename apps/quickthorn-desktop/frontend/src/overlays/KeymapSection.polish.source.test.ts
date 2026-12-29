/**
 * Structural source assertions for task 02-8-keymap-polish: Keymap must be
 * rebuilt on the same visual language as the other three sections (grouped
 * heads, a described tile pair for the preset, the sidebar's search chrome,
 * a bounded command card with the actions attached to it) and must drop the
 * old stacked-listbox / raw-preset-id / stranded-actions-strip idiom, while
 * keeping every test id, keyboard path and persistence contract the guarded
 * e2e specs and `keymap.test.ts` depend on.
 *
 * Vitest runs in `environment: "node"`, so `.tsx` glue is asserted by reading
 * the file — the same idiom `SettingsRedesign.source.test.ts` already uses.
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const keymap = readFileSync(resolve(here, "./KeymapSection.tsx"), "utf8");
const css = readFileSync(resolve(here, "../styles/base.css"), "utf8");

describe("Keymap drops the idiom the other sections already dropped", () => {
  it("renders no bare shell-overlay__list and no raw preset id", () => {
    expect(keymap).not.toContain('class="shell-overlay__list"');
    // `Preset: quickthorn-default` — the wire enum shown to a user as-is.
    expect(keymap).not.toContain("Preset: {preset()");
    expect(keymap).not.toContain('class="shell-overlay__actions"');
  });

  it("uses the shared group head, tile and card building blocks", () => {
    expect(keymap).toContain("appearance-group__label");
    expect(keymap).toContain("keymap-preset-tile");
    expect(keymap).toContain("keymap-commands__list");
    expect(keymap).toContain("keymap-actions");
    expect(keymap).toContain("keymap-kbd");
  });

  it("drives the preset with the same segmentedKeyAction the other sections use", () => {
    expect(keymap).toContain("segmentedKeyAction");
    expect(keymap).toContain("clampChoiceIndex");
    expect(keymap).toContain('role="radiogroup"');
  });

  it("scrolls the roving highlight into the bounded card", () => {
    expect(keymap).toContain("scrollIntoView");
    expect(keymap).toMatch(/block:\s*"nearest"/);
  });
});

describe("Keymap keeps every hook its guarded specs address", () => {
  const HOOKS = [
    'data-testid="keymap-preset-list"',
    'data-testid="keymap-command-list"',
    'data-testid="keymap-filter"',
    'data-testid="keymap-armed"',
    'data-testid="keymap-displaced"',
    'data-testid="keymap-error"',
    'data-testid="keymap-rebind"',
    'data-testid="keymap-reset-all"',
    'data-setting-id="keymap.preset"',
    'data-setting-id="keymap.commands"',
    // The rebind e2e reads the title out of the row and the chords out of
    // the bindings cell; both class/testid pairs must survive the restyle.
    'class="shell-overlay__row-title"',
    "keymap-bindings-",
  ] as const;

  for (const hook of HOOKS) {
    it(`still renders ${hook}`, () => {
      expect(keymap).toContain(hook);
    });
  }

  it("keeps the roving-highlight class the keyboard e2e locates rows by", () => {
    expect(keymap).toContain('"shell-overlay__row--active"');
  });
});

describe("base.css carries the Keymap rules the markup depends on", () => {
  it("bounds the command list so the action bar stays on screen", () => {
    expect(css).toMatch(/\.keymap-commands__list\s*\{[^}]*max-height/);
  });

  it("defines the tile, chord chip and danger-button rules", () => {
    expect(css).toMatch(/\.keymap-preset-tile\s*\{/);
    expect(css).toMatch(/\.keymap-preset-tile--selected\s*\{/);
    expect(css).toMatch(/\.keymap-kbd\s*\{/);
    expect(css).toMatch(/\.keymap-chip__btn\s*\{/);
    expect(css).toMatch(/\.shell-overlay__btn--danger[\s\S]{0,80}\{/);
  });
});
