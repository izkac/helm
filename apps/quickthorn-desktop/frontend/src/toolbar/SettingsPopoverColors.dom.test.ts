/** @vitest-environment jsdom */
/**
 * The theme samples in the toolbar menu show the colors the panes will have:
 * the chosen dark theme for System, the style and the accent.
 */
import { readFileSync } from "node:fs";
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { AccentRoles, UiSettingsSnapshot } from "../generated/api";

const queryMock = vi.hoisted(() => vi.fn());
vi.mock("../api", () => ({ query: queryMock }));
const { SettingsPopover } = await import("./SettingsPopover");
const { SettingsMenuThemeController } = await import("./settingsMenuTheme");
const { applyAppearance } = await import("../theme");

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  document.getElementById("quickthorn-accent")?.remove();
  for (const name of document.documentElement.getAttributeNames()) document.documentElement.removeAttribute(name);
});

async function openMenu(ui: Partial<UiSettingsSnapshot>, write?: () => Promise<UiSettingsSnapshot>) {
  const stored = { first_run_seen: true, theme: "system", ...ui } as UiSettingsSnapshot;
  queryMock.mockResolvedValue({ Settings: { ui: stored } });
  applyAppearance(stored);
  const [snapshot, setSnapshot] = createSignal<ReturnType<InstanceType<typeof SettingsMenuThemeController>["snapshot"]>>();
  const controller = new SettingsMenuThemeController({ onChange: setSnapshot }, write ? { write } : {});
  await controller.open();
  dispose = render(() => createComponent(SettingsPopover, {
    actions: [], bounds: { left: 0, top: 0, width: 300, maxHeight: 500 }, controller,
    get snapshot() { return snapshot()!; },
    onActivate: () => {}, onOpenAppearance: () => {}, popoverRef: () => {},
  }), document.body);
  return controller;
}

const panes = (theme: string) => [...document.querySelectorAll(
  `[data-testid="toolbar-theme-${theme}"] .toolbar-popover__swatch-pane`)] as HTMLElement[];

it.each(["dark", "night-quickthorn"] as const)("draws System with the chosen dark theme %s", async dark => {
  await openMenu({ system_dark_theme: dark });
  expect(panes("system").map(p => p.dataset.theme)).toEqual(["light", dark]);
});

/** The selectors in tokens.css that give a Modern palette to a menu sample. */
function modernSelectors(): string[] {
  const css = readFileSync("src/styles/tokens.css", "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  return css.split("{").flatMap(part => part.slice(part.lastIndexOf("}") + 1).split(","))
    .map(selector => selector.trim())
    .filter(selector => selector.includes('[data-background="modern"]') && selector.includes(".toolbar-popover__swatch-pane"));
}

it("gets the Modern palettes with Modern, and not with Standard", async () => {
  await openMenu({ background: "modern" });
  const modern = modernSelectors();
  const all = [...panes("light"), ...panes("dark"), ...panes("night-quickthorn"), ...panes("system")];
  expect(all).toHaveLength(8);
  for (const pane of all) expect(modern.some(selector => pane.matches(selector)), pane.dataset.theme).toBe(true);
  applyAppearance({ theme: "system", background: "standard" });
  for (const pane of all) expect(modern.some(selector => pane.matches(selector))).toBe(false);
});

it.each([
  ["standard", ["Daylight", "Night Quickthorn", "System", "Dark"]],
  ["modern", ["Porcelain", "Harbor", "System", "Carbon"]],
] as const)("names the %s themes", async (background, labels) => {
  await openMenu({ background });
  expect([...document.querySelectorAll(".toolbar-popover__theme-name")].map(e => e.textContent)).toEqual(labels);
});

it("names the Modern themes while saving", async () => {
  const controller = await openMenu({ theme: "light", background: "modern" }, () => new Promise(() => {}));
  void controller.commit("dark");
  expect(document.querySelector('[data-testid="toolbar-theme-saving"]')?.textContent)
    .toBe("Saving Carbon…Porcelain stays active until saved.");
});

it("gets the chosen accent from the accent style", async () => {
  const roles = (n: number): AccentRoles => ({
    accent: `#${n}0000${n}`, accent_hover: "#111111", accent_ink: "#222222", accent_edge: "#333333",
    cursor_outline: "#444444", cursor_bg: "#555555",
    adjustment: "none", close_to_selection: false, close_to_warning: false,
  });
  await openMenu({ accent: "teal", accent_colors: { dark: roles(1), light: roles(2), night_quickthorn: roles(3) } });
  const rules = [...document.getElementById("quickthorn-accent")!.textContent!.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  for (const [theme, color] of [["dark", roles(1).accent], ["light", roles(2).accent], ["night-quickthorn", roles(3).accent]]) {
    expect(panes(theme!)).toHaveLength(2);
    for (const pane of panes(theme!)) {
      const rule = rules.find(([, selectors]) => selectors!.split(",").some(s => pane.matches(s.trim())));
      expect(rule?.[2], theme).toContain(`--accent: ${color};`);
    }
  }
});
