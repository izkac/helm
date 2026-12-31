/** @vitest-environment jsdom */
/**
 * The resolved theme, Soft background and accent style the shell puts on the
 * document: at startup, and again when the device preference changes.
 */
import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { AccentPalettes, AccentRoles } from "./generated/api";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const renderMock = vi.fn();
vi.mock("solid-js/web", async (original) => ({
  ...(await original<typeof import("solid-js/web")>()),
  render: (...args: unknown[]) => renderMock(...args),
}));

const tokens = readFileSync("src/styles/tokens.css", "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const THEMES = ["dark", "light", "night-quickthorn"] as const;

/** A distinct valid color per theme and role. */
function roles(seed: number): AccentRoles {
  const color = (n: number) => `#${seed}${n}${seed}${n}${seed}${n}`;
  return {
    accent: color(1),
    accent_hover: color(2),
    accent_ink: color(3),
    accent_edge: color(4),
    cursor_outline: color(5),
    cursor_bg: color(6),
    adjustment: "none",
    close_to_selection: false,
    close_to_warning: false,
  };
}
const palettes = (): AccentPalettes => ({ dark: roles(1), light: roles(2), night_quickthorn: roles(3) });
const paletteFor = (all: AccentPalettes, theme: (typeof THEMES)[number]) =>
  theme === "night-quickthorn" ? all.night_quickthorn : all[theme];

let deviceDark = false;
let listeners: (() => void)[] = [];
function setDevice(dark: boolean): void {
  deviceDark = dark;
  for (const listener of listeners) listener();
}

const root = () => document.documentElement;
const accentStyle = () => document.getElementById("quickthorn-accent")?.textContent ?? "";

/** The declarations the accent style gives `selector`, or `null`. */
function accentRule(selector: string): Record<string, string> | null {
  for (const [, selectors, body] of accentStyle().matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (!selectors!.split(",").some((s) => s.trim() === selector)) continue;
    return Object.fromEntries(
      body!.split(";").filter((d) => d.includes(":")).map((d) => {
        const at = d.indexOf(":");
        return [d.slice(0, at).trim(), d.slice(at + 1).trim()];
      }),
    );
  }
  return null;
}
const rootSelector = (theme: string) => `:root:root:root[data-theme="${theme}"]`;

async function freshTheme() {
  vi.resetModules();
  return import("./theme");
}

beforeEach(() => {
  deviceDark = false;
  listeners = [];
  vi.stubGlobal("matchMedia", (media: string) => ({
    media,
    get matches() {
      return media === "(prefers-color-scheme: dark)" && deviceDark;
    },
    addEventListener: (_: string, listener: () => void) => listeners.push(listener),
    removeEventListener: () => {},
  }));
  for (const name of root().getAttributeNames()) root().removeAttribute(name);
  document.head.innerHTML = "";
  invokeMock.mockReset();
  renderMock.mockReset();
});

describe("resolving the saved theme", () => {
  it("keeps an explicit theme and turns System into the device's side", async () => {
    const { resolveTheme } = await freshTheme();
    for (const dark of [false, true]) {
      for (const theme of THEMES) expect(resolveTheme(theme, "dark", dark)).toBe(theme);
    }
    expect(resolveTheme("system", "night-quickthorn", false)).toBe("light");
    expect(resolveTheme("system", "night-quickthorn", true)).toBe("night-quickthorn");
    expect(resolveTheme("system", "dark", true)).toBe("dark");
  });

  it("sets data-theme for System and follows the device without a core request", async () => {
    const { applyAppearance } = await freshTheme();
    const ui = { theme: "system" as const, system_dark_theme: "night-quickthorn" as const };
    applyAppearance(ui);
    applyAppearance(ui);
    expect(root().getAttribute("data-theme")).toBe("light");
    expect(listeners).toHaveLength(1);

    setDevice(true);
    expect(root().getAttribute("data-theme")).toBe("night-quickthorn");
    setDevice(false);
    expect(root().getAttribute("data-theme")).toBe("light");
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("ignores the device once an explicit theme is chosen", async () => {
    const { applyAppearance, applyTheme } = await freshTheme();
    applyAppearance({ theme: "system" });
    applyTheme("light");
    setDevice(true);
    expect(root().getAttribute("data-theme")).toBe("light");
  });

  it("keeps the chosen dark theme when only the theme is applied again", async () => {
    const { applyAppearance, applyTheme } = await freshTheme();
    deviceDark = true;
    applyAppearance({ theme: "light", system_dark_theme: "night-quickthorn", background: "soft" });
    applyTheme("system");
    expect(root().getAttribute("data-theme")).toBe("night-quickthorn");
    expect(root().getAttribute("data-background")).toBe("soft");
  });

  it("tells the native menu that Night Quickthorn is dark on a light device", async () => {
    const { applyAppearance, isDarkThemeActive } = await freshTheme();
    applyAppearance({ theme: "night-quickthorn" });
    expect(isDarkThemeActive()).toBe(true);
    applyAppearance({ theme: "dark" });
    expect(isDarkThemeActive()).toBe(true);
    deviceDark = true;
    applyAppearance({ theme: "light" });
    expect(isDarkThemeActive()).toBe(false);
    root().removeAttribute("data-theme");
    expect(isDarkThemeActive()).toBe(true);
  });
});

describe("the Soft background attribute", () => {
  it("is set for Soft and absent for Standard", async () => {
    const { applyAppearance } = await freshTheme();
    applyAppearance({ theme: "dark", background: "soft" });
    expect(root().getAttribute("data-background")).toBe("soft");
    applyAppearance({ theme: "dark", background: "standard" });
    expect(root().hasAttribute("data-background")).toBe(false);
  });
});

describe("the accent style", () => {
  it("writes every role for each theme, its tile and its toolbar pane", async () => {
    const { applyAppearance } = await freshTheme();
    const all = palettes();
    applyAppearance({ theme: "dark", accent: "teal", accent_colors: all });
    for (const theme of THEMES) {
      const colors = paletteFor(all, theme);
      const rule = accentRule(rootSelector(theme))!;
      expect(rule).toMatchObject({
        "--accent": colors.accent,
        "--accent-hover": colors.accent_hover,
        "--accent-ink": colors.accent_ink,
        "--accent-edge": colors.accent_edge,
        "--cursor-outline": colors.cursor_outline,
        "--cursor-bg": colors.cursor_bg,
      });
      // The focus ring is the accent at the alpha tokens.css gives this theme.
      const own = theme === "dark" ? /\n:root \{[^}]*\}/ : new RegExp(`\\n:root\\[data-theme="${theme}"\\],[^{]*\\{[^}]*\\}`);
      const alpha = own.exec(tokens)![0].match(/--focus-ring:[^;]*\/\s*([\d.]+)\)/)![1];
      const [r, g, b] = [1, 3, 5].map((i) => parseInt(colors.accent.slice(i, i + 2), 16));
      expect(rule["--focus-ring"]).toBe(`rgb(${r} ${g} ${b} / ${alpha})`);
      expect(rule).not.toHaveProperty("--notice");
      expect(accentRule(`:root:root:root .appearance-theme-tile__scene[data-theme="${theme}"]`)).toEqual(rule);
      expect(accentRule(`:root:root:root .toolbar-popover__swatch-pane[data-theme="${theme}"]`)).toEqual(rule);
    }
    expect(document.querySelectorAll("#quickthorn-accent")).toHaveLength(1);
  });

  it("outranks every Soft block in tokens.css", async () => {
    const { applyAppearance } = await freshTheme();
    applyAppearance({ theme: "dark", background: "soft", accent: "teal", accent_colors: palettes() });
    const rank = (selector: string) => (selector.match(/:root|\.[\w-]+|\[[^\]]*\]/g) ?? []).length;
    const soft = [...tokens.matchAll(/([^{}]*\[data-background="soft"\][^{}]*)\{/g)]
      .flatMap((m) => m[1]!.split(",").map((s) => s.trim()));
    expect(soft).toHaveLength(THEMES.length * 3);
    const ours = accentStyle().match(/[^{}]+(?=\{)/g)!.flatMap((l) => l.split(",").map((s) => s.trim()));
    for (const selector of soft) {
      const theme = /data-theme="([\w-]+)"/.exec(selector)![1];
      const element = /\.[\w-]+/.exec(selector)?.[0];
      const match = ours.find(
        (s) => s.includes(`data-theme="${theme}"`) && /\.[\w-]+/.exec(s)?.[0] === element,
      )!;
      expect(rank(match), match).toBeGreaterThan(rank(selector));
    }
  });

  it("is not written for Brass, and is removed when Brass returns", async () => {
    const { applyAppearance } = await freshTheme();
    applyAppearance({ theme: "dark", accent: "brass", accent_colors: palettes() });
    expect(document.getElementById("quickthorn-accent")).toBeNull();
    applyAppearance({ theme: "dark", accent: "teal", accent_colors: palettes() });
    expect(accentStyle()).not.toBe("");
    applyAppearance({ theme: "dark", accent: "brass", accent_colors: palettes() });
    expect(document.getElementById("quickthorn-accent")).toBeNull();
  });

  it("writes nothing for a theme with a malformed color", async () => {
    const { applyAppearance } = await freshTheme();
    for (const bad of ["red", "#12345", "#ABCDEF", "#111111;} body{color:#222222"]) {
      const all = palettes();
      all.light.cursor_bg = bad;
      applyAppearance({ theme: "dark", accent: "teal", accent_colors: all });
      expect(accentRule(rootSelector("light")), bad).toBeNull();
      expect(accentStyle()).not.toContain(all.light.accent);
      expect(accentRule(rootSelector("dark"))?.["--accent"]).toBe(all.dark.accent);
    }
  });
});

describe("startup", () => {
  /** Run the real entry point and report the document as `render` found it. */
  async function boot(settings: () => unknown) {
    document.body.innerHTML = '<div id="root"></div>';
    invokeMock.mockImplementation(async (command: string, args?: { query?: unknown }) => {
      if (command === "run_query" && args?.query === "Settings") return settings();
      return false;
    });
    let atMount: { theme: string | null; background: string | null; accent: string } | null = null;
    renderMock.mockImplementation(() => {
      atMount = {
        theme: root().getAttribute("data-theme"),
        background: root().getAttribute("data-background"),
        accent: accentStyle(),
      };
    });
    vi.resetModules();
    await import("./main");
    await vi.waitFor(() => expect(renderMock).toHaveBeenCalled());
    return atMount!;
  }

  // Compiles and loads the whole app: about 10 s alone, longer on a busy machine.
  const COLD_APP_LOAD_MS = 120_000;

  it("applies theme, background and accent before the app mounts", async () => {
    deviceDark = true;
    const all = palettes();
    const atMount = await boot(() => ({
      Settings: {
        ui: {
          theme: "system",
          system_dark_theme: "night-quickthorn",
          background: "soft",
          accent: "teal",
          accent_colors: all,
        },
        keymap: {},
      },
    }));
    expect(atMount.theme).toBe("night-quickthorn");
    expect(atMount.background).toBe("soft");
    expect(atMount.accent).toContain(all.night_quickthorn.accent);
  }, COLD_APP_LOAD_MS);

  it("leaves the document to the stylesheet when settings cannot be read", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const atMount = await boot(() => {
      throw new Error("unreadable");
    });
    expect(atMount).toEqual({ theme: null, background: null, accent: "" });
    setDevice(true);
    expect(root().hasAttribute("data-theme")).toBe(false);
  }, COLD_APP_LOAD_MS);
});

describe("the config-ui autorun's theme pick", () => {
  it("skips the theme System already shows, so a live re-apply is visible", async () => {
    const { pickThemeDifferingFrom } = await import("./overlays/autorun-proof");
    expect(pickThemeDifferingFrom(["system", "dark", "light"], "system", "dark")).toBe("light");
  });
});
