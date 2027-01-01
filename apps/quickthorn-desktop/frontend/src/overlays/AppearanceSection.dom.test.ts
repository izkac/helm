/** @vitest-environment jsdom */
/**
 * The Appearance screen in the real Settings dialog, over a fake core that
 * stores what it is told and answers with what it stores.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type {
  AccentPalettes, AccentRoles, Command, Query, SettingsSnapshot, UiSettingsSnapshot,
} from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({
  query: boundary.query,
  configDiagnostics: async () => ({ queueError: null, settingsError: null, sessionError: null, connectionsError: null,
    keymapError: null, hotlistError: null, suggestionsError: null, discoveryError: null }),
}));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { SettingsOverlay } = await import("./SettingsOverlay");
const { applyAppearance } = await import("../theme");
const { searchSettings, SETTINGS_SEARCH_INDEX } = await import("./settingsSearch");
const {
  CURSOR_STYLE_OPTIONS, DENSITY_OPTIONS, ICON_SIZE_OPTIONS, ROW_HOVER_COLOR_OPTIONS,
  SELECTION_STYLE_OPTIONS, THEME_OPTIONS,
} = await import("./appearance");

let ui: UiSettingsSnapshot;
let commands: Command[];
let dispose: (() => void) | undefined;

const snapshot = (): SettingsSnapshot => ({
  // Core's snapshot carries the stored accent already resolved.
  ui: { ...ui, accent_colors: palettes(ui.background ?? "standard", ui.accent ?? "brass") }, keymap: { preset: "quickthorn-default" }, tools: { editor: "" },
  viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
  panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
  safety: { confirm_permanent_delete: true, confirm_trash: true },
});

/** What the fake core reports for a color, beyond the color itself. */
let reports: Record<string, Partial<Record<keyof AccentPalettes, Partial<AccentRoles>>>>;

/** A made-up but distinct color per background, accent, theme and role. */
function fakeColor(...parts: (string | number)[]): string {
  let hash = 2166136261;
  for (const c of parts.join("|")) hash = Math.imul(hash ^ c.charCodeAt(0), 16777619) >>> 0;
  return `#${(hash & 0xffffff).toString(16).padStart(6, "0")}`;
}

function palettes(background: string, accent: string): AccentPalettes {
  const roles = (theme: keyof AccentPalettes): AccentRoles => {
    const color = (role: string) => fakeColor(background, accent, theme, role);
    return {
      accent: color("accent"), accent_hover: color("hover"), accent_ink: color("ink"),
      accent_edge: color("edge"), cursor_outline: color("outline"), cursor_bg: color("bg"),
      adjustment: "none", close_to_selection: false, close_to_warning: false,
      ...reports[accent]?.[theme],
    };
  };
  return { dark: roles("dark"), light: roles("light"), night_quickthorn: roles("night_quickthorn") };
}

async function answer(request: Query) {
  if (request === "Settings") return { Settings: snapshot() };
  if (typeof request !== "string" && "AccentColors" in request) {
    const { background, accent } = request.AccentColors;
    return { AccentColors: palettes(background, accent) };
  }
  throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
}

async function store(command: Command) {
  commands.push(command);
  if (typeof command !== "string" && "UpdateSettings" in command) ui = { ...ui, ...(command.UpdateSettings as object) };
  return null;
}

beforeEach(() => {
  ui = { first_run_seen: true, theme: "system" };
  commands = [];
  reports = {};
  boundary.query.mockReset().mockImplementation(answer);
  boundary.send.mockReset().mockImplementation(store);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  for (const name of document.documentElement.getAttributeNames()) document.documentElement.removeAttribute(name);
  document.getElementById("quickthorn-accent")?.remove();
});

const find = <T extends Element = HTMLElement>(selector: string) => document.querySelector<T & HTMLElement>(selector);
const byId = (testId: string) => find(`[data-testid="${testId}"]`)!;
const setting = (id: string) => find(`[data-setting-id="${id}"]`);
const group = () => find<HTMLDetailsElement>("details.appearance-more")!;
const before = (a: Element, b: Element) =>
  Boolean(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);

async function open(initialSection: "appearance" | "general" = "appearance") {
  // As at startup: the document is colored before anything is shown.
  applyAppearance(snapshot().ui);
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(SettingsOverlay, {
    initialSection, onDismissed: vi.fn(), onCommandRegistryChange: vi.fn(),
  }), host);
  if (initialSection === "appearance") {
    await vi.waitFor(() => expect(byId("appearance-row-hover-color-list")).not.toBeNull());
  }
}

function searchFor(entryId: string) {
  const entry = SETTINGS_SEARCH_INDEX.find(e => e.id === entryId)!;
  const input = find<HTMLInputElement>('[data-testid="settings-search-input"]')!;
  input.value = entry.label;
  input.dispatchEvent(new InputEvent("input", { bubbles: true }));
  byId(`settings-search-result-${entryId}`).click();
}

const GROUP_IDS = [
  "appearance.icon-sets", "appearance.cursor-style", "appearance.selection-style",
  "appearance.selection-opacity", "appearance.row-hover", "appearance.row-hover-color", "ui.folder_tree",
];

describe("layout", () => {
  it("shows the sample first and keeps the row, icon and folder tree settings in a closed group", async () => {
    await open();
    const order = [byId("appearance-sample"), byId("appearance-theme-list"), byId("appearance-density-list"),
      byId("appearance-icon-size-list"), group()];
    for (let i = 1; i < order.length; i++) expect(before(order[i - 1]!, order[i]!), `item ${i}`).toBe(true);
    expect(group().open).toBe(false);
    expect(group().querySelector("summary")?.textContent).toBe("Rows, icons and more");

    const grouped = GROUP_IDS.map(id => setting(id)!);
    for (const [i, control] of grouped.entries()) {
      expect(group().contains(control), GROUP_IDS[i]).toBe(true);
      if (i > 0) expect(before(grouped[i - 1]!, control), GROUP_IDS[i]).toBe(true);
    }
    for (const id of ["appearance.theme", "appearance.density", "appearance.icon-size"]) {
      expect(group().contains(setting(id)), id).toBe(false);
    }
  });

  it("keeps every control and its test id", async () => {
    await open();
    for (const entry of SETTINGS_SEARCH_INDEX.filter(e => e.section === "appearance")) {
      expect(setting(entry.id), entry.id).not.toBeNull();
    }
    const testIds = [
      "appearance-theme-list", "appearance-density-list", "appearance-icon-size-list",
      "appearance-cursor-style-list", "appearance-selection-style-list", "appearance-selection-opacity",
      "appearance-selection-opacity-value", "appearance-row-hover", "appearance-row-hover-color-list",
      "appearance-sample", "folder-tree-layout-preview",
      ...THEME_OPTIONS.map(o => `appearance-theme-${o.id}`),
      ...DENSITY_OPTIONS.map(o => `appearance-density-${o.id}`),
      ...ICON_SIZE_OPTIONS.map(o => `appearance-icon-size-${o.id}`),
      ...CURSOR_STYLE_OPTIONS.map(o => `appearance-cursor-style-${o.id}`),
      ...SELECTION_STYLE_OPTIONS.map(o => `appearance-selection-style-${o.id}`),
      ...ROW_HOVER_COLOR_OPTIONS.map(o => `appearance-row-hover-color-${o.id}`),
    ];
    for (const id of testIds) expect(byId(id), id).not.toBeNull();
    expect(find('[aria-label="Toolbar icons"]')).not.toBeNull();
  });

  it("opens the group and focuses the control a search result names", async () => {
    await open();
    for (const id of GROUP_IDS) {
      group().open = false;
      searchFor(id);
      expect(group().open, id).toBe(true);
      expect(document.activeElement, id).toBe(setting(id));
    }
  });

  it("waits for a control that is still loading when search comes from another section", async () => {
    await open("general");
    searchFor("appearance.icon-sets");
    await vi.waitFor(() => expect(document.activeElement).toBe(setting("appearance.icon-sets")));
    expect(group().open).toBe(true);
    expect((document.activeElement as HTMLSelectElement).matches(":disabled")).toBe(false);
  });
});

describe("theme tiles", () => {
  const tiles = () => [...byId("appearance-theme-list").querySelectorAll('[role="radio"]')] as HTMLElement[];
  const scenes = (id: string) =>
    [...byId(`appearance-theme-${id}`).querySelectorAll("[data-theme]")].map(e => e.getAttribute("data-theme"));
  const checked = () => tiles().filter(t => t.getAttribute("aria-checked") === "true").map(t => t.dataset.testid);

  it("shows four tiles and walks them in the visible order with the arrows", async () => {
    ui.theme = "light";
    await open();
    const visible = ["light", "dark", "night-quickthorn", "system"].map(id => `appearance-theme-${id}`);
    expect(tiles().map(t => t.dataset.testid)).toEqual(visible);
    const list = byId("appearance-theme-list");
    const press = (key: string) => list.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    for (const next of visible.slice(1)) {
      press("ArrowRight");
      await vi.waitFor(() => expect(checked()).toEqual([next]));
    }
    press("ArrowDown");
    await vi.waitFor(() => expect(checked()).toEqual([visible.at(-1)]));
    press("ArrowLeft");
    await vi.waitFor(() => expect(ui.theme).toBe("night-quickthorn"));
    expect(checked()).toEqual([visible.at(-2)]);
  });

  it.each(["dark", "night-quickthorn"] as const)("draws the System tile with the chosen dark theme %s", async dark => {
    ui.theme = "light";
    ui.system_dark_theme = dark;
    await open();
    await vi.waitFor(() => expect(scenes("system")).toEqual(["light", dark]));
    expect(scenes("night-quickthorn")).toEqual(["night-quickthorn", "night-quickthorn"]);
  });
});

const radios = (listId: string) => [...byId(listId).querySelectorAll('[role="radio"]')] as HTMLElement[];
const chosen = (listId: string) =>
  radios(listId).filter(r => r.getAttribute("aria-checked") === "true").map(r => r.textContent);
const option = (listId: string, label: string) => radios(listId).find(r => r.textContent === label)!;
const written = () => commands.map(c => (c as { UpdateSettings: unknown }).UpdateSettings);
const rootAttr = (name: string) => document.documentElement.getAttribute(name);
const row = (control: Element) => control.closest<HTMLElement>(".appearance-choice")!;
const reset = (label: string) => find<HTMLButtonElement>(`[aria-label="Reset ${label} to default"]`)!;
const pressOn = (element: Element, key: string) =>
  element.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));

describe("Style", () => {
  const list = "appearance-background-list";

  it("saves the choice, colors the document and resets to Standard", async () => {
    await open();
    expect(before(byId("appearance-sample"), byId(list))).toBe(true);
    expect(before(byId(list), byId("appearance-theme-list"))).toBe(true);
    expect(byId(list).getAttribute("aria-label")).toBe("Style");
    expect(radios(list).map(r => r.textContent)).toEqual(["Standard", "Modern"]);
    expect(row(byId(list)).textContent).toContain(
      "Changes the colors, controls and default accent for every theme.");
    expect(chosen(list)).toEqual(["Standard"]);
    expect(reset("Style").disabled).toBe(true);

    option(list, "Modern").click();
    await vi.waitFor(() => expect(rootAttr("data-background")).toBe("modern"));
    expect(chosen(list)).toEqual(["Modern"]);
    expect(written()).toEqual([{ background: "modern" }]);

    reset("Style").click();
    await vi.waitFor(() => expect(rootAttr("data-background")).toBeNull());
    expect(chosen(list)).toEqual(["Standard"]);
    expect(written().at(-1)).toEqual({ background: "standard" });
  });

  const tileNames = () =>
    [...document.querySelectorAll(".appearance-theme-tile__name")].map(e => e.textContent);
  const standardNames = ["Daylight", "Dark", "Night Quickthorn", "System"];
  const modernNames = ["Porcelain", "Carbon", "Harbor", "System"];

  it("renames the themes with the style and keeps the chosen one", async () => {
    await open();
    expect(tileNames()).toEqual(standardNames);
    option(list, "Modern").click();
    await vi.waitFor(() => expect(tileNames()).toEqual(modernNames));
    const darkList = "appearance-system-dark-list";
    expect(radios(darkList).map(r => r.textContent)).toEqual(["Carbon", "Harbor"]);
    expect(row(byId(darkList)).textContent).toContain("System uses Porcelain when your device is light.");
    option(darkList, "Harbor").click();
    await vi.waitFor(() => expect(ui.system_dark_theme).toBe("night-quickthorn"));
    expect(ui.theme).toBe("system");

    option(list, "Standard").click();
    await vi.waitFor(() => expect(tileNames()).toEqual(standardNames));
    expect(chosen(darkList)).toEqual(["Night Quickthorn"]);
  });

  it("calls the default active row Theme default in Modern only, without changing it", async () => {
    await open();
    const cursorList = "appearance-cursor-style-list";
    const rest = ["Thin", "Left bar", "Underline"];
    expect(radios(cursorList).map(r => r.textContent)).toEqual(["Outline", ...rest]);
    option(list, "Modern").click();
    await vi.waitFor(() => expect(radios(cursorList).map(r => r.textContent)).toEqual(["Theme default", ...rest]));
    expect(chosen(cursorList)).toEqual(["Theme default"]);
    expect(written()).toEqual([{ background: "modern" }]);
    option(list, "Standard").click();
    await vi.waitFor(() => expect(chosen(cursorList)).toEqual(["Outline"]));
  });

  it("opens with the names of the stored style, and keeps them when a change is refused", async () => {
    ui.background = "modern";
    await open();
    expect(tileNames()).toEqual(modernNames);
    expect(chosen(list)).toEqual(["Modern"]);
    boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
    option(list, "Standard").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
    expect(tileNames()).toEqual(modernNames);
  });

  it("is chosen from the keyboard", async () => {
    await open();
    expect(byId(list).tabIndex).toBe(0);
    pressOn(byId(list), "ArrowRight");
    await vi.waitFor(() => expect(ui.background).toBe("modern"));
    pressOn(byId(list), "ArrowLeft");
    await vi.waitFor(() => expect(ui.background).toBe("standard"));
    expect(chosen(list)).toEqual(["Standard"]);
  });

  it("keeps the earlier value and says why when the write is refused", async () => {
    await open();
    boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
    option(list, "Modern").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
    expect(chosen(list)).toEqual(["Standard"]);
    expect(rootAttr("data-background")).toBeNull();
  });

  it("settles on the last choice when the reads come back out of order", async () => {
    await open();
    const replies: (() => void)[] = [];
    boundary.query.mockImplementation((request: Query) => {
      const value = answer(request);
      return new Promise(resolve => replies.push(() => resolve(value)));
    });
    option(list, "Modern").click();
    await vi.waitFor(() => expect(replies).toHaveLength(1));
    option(list, "Standard").click();
    await vi.waitFor(() => expect(replies).toHaveLength(2));
    replies[1]!();
    replies[0]!();
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(chosen(list)).toEqual(["Standard"]);
    expect(rootAttr("data-background")).toBeNull();
  });
});

describe("the theme System uses on a dark device", () => {
  const list = "appearance-system-dark-list";
  beforeEach(() => {
    vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener: () => {} }));
  });
  afterEach(() => vi.unstubAllGlobals());

  it("is offered only with System, and keeps its value while hidden", async () => {
    await open();
    expect(row(byId(list)).textContent).toContain("When your device is dark");
    expect(row(byId(list)).textContent).toContain("System uses Daylight when your device is light.");
    expect(radios(list).map(r => r.textContent)).toEqual(["Dark", "Night Quickthorn"]);
    expect(chosen(list)).toEqual(["Dark"]);

    option(list, "Night Quickthorn").click();
    await vi.waitFor(() => expect(rootAttr("data-theme")).toBe("night-quickthorn"));
    expect(written()).toEqual([{ system_dark_theme: "night-quickthorn" }]);
    expect([...byId("appearance-theme-system").querySelectorAll("[data-theme]")]
      .map(e => e.getAttribute("data-theme"))).toEqual(["light", "night-quickthorn"]);

    byId("appearance-theme-light").click();
    await vi.waitFor(() => expect(byId(list)).toBeNull());
    expect(ui.system_dark_theme).toBe("night-quickthorn");

    byId("appearance-theme-system").click();
    await vi.waitFor(() => expect(byId(list)).not.toBeNull());
    expect(chosen(list)).toEqual(["Night Quickthorn"]);
  });

  it("resets to Dark and is chosen from the keyboard", async () => {
    await open();
    expect(reset("When your device is dark").disabled).toBe(true);
    pressOn(byId(list), "ArrowDown");
    await vi.waitFor(() => expect(ui.system_dark_theme).toBe("night-quickthorn"));
    await vi.waitFor(() => expect(reset("When your device is dark").disabled).toBe(false));
    reset("When your device is dark").click();
    await vi.waitFor(() => expect(ui.system_dark_theme).toBe("dark"));
    expect(chosen(list)).toEqual(["Dark"]);
  });

  it("keeps the earlier value when the write is refused", async () => {
    await open();
    boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
    option(list, "Night Quickthorn").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
    expect(chosen(list)).toEqual(["Dark"]);
  });

  it.each(["appearance", "general"] as const)(
    "leads search from %s to the theme tiles while it is hidden", async from => {
      ui.theme = "light";
      await open(from);
      searchFor("appearance.system-dark-theme");
      await vi.waitFor(() => expect(document.activeElement).toBe(setting("appearance.theme")));
    });
});

describe("search words", () => {
  it.each(["style", "background", "standard", "modern", "porcelain", "carbon", "harbor"])(
    "finds Style by %s", word => {
      expect(searchSettings(word).map(e => e.id)).toContain("appearance.background");
    });
  it.each(["device", "night"])("finds the device-dark choice by %s", word => {
    expect(searchSettings(word).map(e => e.id)).toContain("appearance.system-dark-theme");
  });
});

describe("Accent color", () => {
  const list = "appearance-accent-list";
  const names = ["Brass", "Teal", "Green", "Violet", "Pink", "Graphite", "Custom color"];
  const name = () => checkedRadios().map(r => r.getAttribute("aria-label"));
  const checkedRadios = () => radios(list).filter(r => r.getAttribute("aria-checked") === "true");
  const swatch = (label: string) => radios(list).find(r => r.getAttribute("aria-label") === label)!;
  const sample = (property: string) => byId("appearance-sample").style.getPropertyValue(property);
  const picker = () => find<HTMLInputElement>('input[type="color"][aria-label="Pick a custom accent color"]')!;
  const code = () => find<HTMLInputElement>('[aria-label="Custom accent color code"]')!;
  const note = () => find('[data-testid="appearance-accent-note"]')!;
  const documentStyle = () => document.getElementById("quickthorn-accent")?.textContent ?? "";
  const accentWrites = () => written().filter(patch => "accent" in (patch as object));
  const type = (input: HTMLInputElement, value: string) => {
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  const close = (input: HTMLInputElement) => input.dispatchEvent(new Event("change", { bubbles: true }));
  const leave = (input: HTMLInputElement) => input.dispatchEvent(new FocusEvent("blur"));
  const settle = () => new Promise(resolve => setTimeout(resolve, 0));

  /** Hold back the answers for custom colors until the test releases them. */
  function holdPreviews() {
    const asked: { accent: string; reply: () => Promise<void> }[] = [];
    boundary.query.mockImplementation((request: Query) => {
      if (typeof request === "string" || !("AccentColors" in request) || !request.AccentColors.accent.startsWith("#")) {
        return answer(request);
      }
      return new Promise(resolve => asked.push({
        accent: request.AccentColors.accent,
        reply: async () => { resolve(await answer(request)); await settle(); },
      }));
    });
    return asked;
  }

  beforeEach(() => { ui.theme = "light"; });

  async function openCustom() {
    await open();
    await vi.waitFor(() => expect(swatch("Brass").parentElement!.style.getPropertyValue("--swatch-brass")).not.toBe(""));
    swatch("Custom color").click();
    await vi.waitFor(() => expect(code()).not.toBeNull());
  }

  it("offers the six names and Custom, with the colors core resolves", async () => {
    await open();
    expect(before(byId("appearance-background-list"), byId(list))).toBe(true);
    expect(before(byId(list), byId("appearance-density-list"))).toBe(true);
    expect(radios(list).map(r => r.getAttribute("aria-label"))).toEqual(names);
    expect(byId(list).tabIndex).toBe(0);
    expect(name()).toEqual(["Brass"]);
    expect(row(byId(list)).textContent).toContain("Accent color: Brass");
    expect(row(byId(list)).textContent).toContain("Marks the active pane, the current file and keyboard focus.");
    const color = (id: string) => byId(list).style.getPropertyValue(`--swatch-${id}`);
    for (const background of ["standard", "modern"]) {
      if (background === "modern") option("appearance-background-list", "Modern").click();
      for (const id of ["brass", "teal", "graphite"]) {
        await vi.waitFor(() => expect(color(id), id).toBe(palettes(background, id).light.accent_edge));
      }
    }
    expect(code()).toBeNull();
  });

  it("saves a named color, colors the document and resets to Brass", async () => {
    await open();
    expect(reset("Accent color").disabled).toBe(true);
    swatch("Teal").click();
    await vi.waitFor(() => expect(documentStyle()).toContain(palettes("standard", "teal").light.accent));
    expect(name()).toEqual(["Teal"]);
    expect(row(byId(list)).textContent).toContain("Accent color: Teal");
    expect(accentWrites()).toEqual([{ accent: "teal" }]);
    expect(note()).toBeNull();
    reset("Accent color").click();
    await vi.waitFor(() => expect(documentStyle()).toBe(""));
    expect(name()).toEqual(["Brass"]);
  });

  it("calls the default accent Theme color in Modern, and keeps a chosen accent", async () => {
    ui.background = "modern";
    await open();
    expect(radios(list).map(r => r.getAttribute("aria-label"))).toEqual(["Theme color", ...names.slice(1)]);
    expect(row(byId(list)).textContent).toContain("Accent color: Theme color");
    swatch("Teal").click();
    await vi.waitFor(() => expect(ui.accent).toBe("teal"));
    option("appearance-background-list", "Standard").click();
    await vi.waitFor(() => expect(swatch("Brass")).toBeDefined());
    expect(name()).toEqual(["Teal"]);
    expect(accentWrites()).toEqual([{ accent: "teal" }]);
  });

  it("moves with the arrows, and reaching Custom saves nothing", async () => {
    ui.accent = "pink";
    await open();
    pressOn(byId(list), "ArrowRight");
    await vi.waitFor(() => expect(ui.accent).toBe("graphite"));
    pressOn(byId(list), "ArrowRight");
    expect(name()).toEqual(["Custom color"]);
    pressOn(byId(list), "Enter");
    await settle();
    expect(accentWrites()).toEqual([{ accent: "graphite" }]);
    expect(code()).not.toBeNull();
  });

  it("starts Custom from the current color and saves only a change", async () => {
    await openCustom();
    const start = palettes("standard", "brass").light.accent;
    expect(code().value).toBe(start);
    expect(picker().value).toBe(start);
    leave(code());
    pressOn(code(), "Enter");
    await settle();
    expect(commands).toEqual([]);
  });

  it("follows the picker on the sample only, one request at a time, ending on the last color", async () => {
    await openCustom();
    const asked = holdPreviews();
    for (const color of ["#111111", "#222222", "#333333"]) type(picker(), color);
    expect(asked.map(a => a.accent)).toEqual(["#111111"]);
    await asked[0]!.reply();
    expect(sample("--cursor-outline")).toBe(palettes("standard", "#111111").light.cursor_outline);
    expect(asked.map(a => a.accent)).toEqual(["#111111", "#333333"]);
    await asked[1]!.reply();
    const shown = palettes("standard", "#333333").light;
    expect(sample("--accent")).toBe(shown.accent);
    expect(sample("--cursor-outline")).toBe(shown.cursor_outline);
    expect(sample("--cursor-bg")).toBe(shown.cursor_bg);
    expect(sample("--cursor-fill")).toBe(shown.accent);
    expect(swatch("Custom color").querySelector("span")!.getAttribute("style")).toContain("background");
    expect(code().value).toBe("#333333");
    expect(documentStyle()).toBe("");
    expect(document.documentElement.getAttribute("style")).toBeNull();
    expect(commands).toEqual([]);
  });

  it("saves when the picker closes, once", async () => {
    await openCustom();
    type(picker(), "#336699");
    await settle();
    close(picker());
    await vi.waitFor(() => expect(documentStyle()).toContain(palettes("standard", "#336699").light.accent));
    await vi.waitFor(() => expect(sample("--accent")).toBe(""));
    close(picker());
    leave(code());
    await settle();
    expect(accentWrites()).toEqual([{ accent: "#336699" }]);
    expect(name()).toEqual(["Custom color"]);
  });

  it("ignores a preview that answers after another color was chosen", async () => {
    await openCustom();
    const asked = holdPreviews();
    type(picker(), "#111111");
    swatch("Teal").click();
    await asked[0]!.reply();
    expect(sample("--accent")).toBe("");
    expect(name()).toEqual(["Teal"]);
  });

  it("drops the preview when Settings closes", async () => {
    await openCustom();
    const asked = holdPreviews();
    type(picker(), "#111111");
    dispose!();
    dispose = undefined;
    await asked[0]!.reply();
    expect(commands).toEqual([]);
    expect(documentStyle()).toBe("");
  });

  it("keeps an invalid code, explains it and leaves the accent alone", async () => {
    await openCustom();
    for (const commit of [() => pressOn(code(), "Enter"), () => leave(code())]) {
      type(code(), "#12");
      expect(code().getAttribute("aria-invalid")).toBe("false");
      commit();
      await settle();
      expect(code().value).toBe("#12");
      expect(code().getAttribute("aria-invalid")).toBe("true");
      expect(note().textContent).toBe("Enter a color like #2A9D8F.");
      expect(note().getAttribute("role")).toBe("status");
    }
    expect(commands).toEqual([]);
  });

  it("accepts a code without # in either case, and does not write it twice", async () => {
    await openCustom();
    type(code(), "2A9d8F");
    pressOn(code(), "Enter");
    await vi.waitFor(() => expect(ui.accent).toBe("#2a9d8f"));
    await vi.waitFor(() => expect(code().value).toBe("#2a9d8f"));
    type(code(), "#2A9D8F");
    leave(code());
    await settle();
    expect(accentWrites()).toEqual([{ accent: "#2a9d8f" }]);
    expect(code().getAttribute("aria-invalid")).toBe("false");
  });

  it("says what core did to a custom color on the theme on screen", async () => {
    reports["#ffff00"] = {
      light: { adjustment: "darker", close_to_warning: true },
      dark: { adjustment: "lighter", close_to_selection: true },
    };
    ui.accent = "#ffff00";
    await open();
    await vi.waitFor(() => expect(note()?.textContent).toBe(
      "Made darker so it stays visible on this background. Close to the warning and error colors."));
    byId("appearance-theme-dark").click();
    await vi.waitFor(() => expect(note().textContent).toBe(
      "Made lighter so it stays visible on this background. " +
      "Close to the selection color, so the current file may be harder to spot."));
    swatch("Teal").click();
    await vi.waitFor(() => expect(note()).toBeNull());
  });

  it("shows the notes while previewing", async () => {
    reports["#eeee00"] = { light: { adjustment: "darker" } };
    await openCustom();
    type(picker(), "#eeee00");
    await vi.waitFor(() => expect(note().textContent).toBe("Made darker so it stays visible on this background."));
  });

  it("keeps the earlier color and says why when the write is refused", async () => {
    await open();
    boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
    swatch("Violet").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
    expect(name()).toEqual(["Brass"]);
    expect(documentStyle()).toBe("");
  });

  /** Hold back the next settings read, which keeps that write pending. */
  function holdNextRead() {
    let release!: () => Promise<void>;
    let held = false;
    boundary.query.mockImplementation((request: Query) => {
      if (request !== "Settings" || held) return answer(request);
      held = true;
      const value = answer(request);
      return new Promise(resolve => { release = async () => { resolve(await value); await settle(); }; });
    });
    return { reached: () => vi.waitFor(() => expect(held).toBe(true)), release: () => release() };
  }

  it.each(["Enter", "leaving the field", "the picker"])(
    "shows the stored color after a refusal and writes again on %s", async way => {
      await openCustom();
      boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
      type(code(), "#336699");
      pressOn(code(), "Enter");
      await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
      await settle();
      expect(name()).toEqual(["Brass"]);
      expect(row(byId(list)).textContent).toContain("Accent color: Brass");
      expect(documentStyle()).toBe("");
      expect(code().value).toBe("#336699");

      if (way === "Enter") pressOn(code(), "Enter");
      else if (way === "leaving the field") leave(code());
      else { type(picker(), "#336699"); close(picker()); }
      await vi.waitFor(() => expect(ui.accent).toBe("#336699"));
      await vi.waitFor(() => expect(name()).toEqual(["Custom color"]));
      expect(accentWrites()).toEqual([{ accent: "#336699" }]);
      expect(document.body.textContent).not.toContain("the settings file is read-only");
    });

  it("settles on the stored color when a later choice is refused before an earlier one lands", async () => {
    await open();
    const read = holdNextRead();
    swatch("Teal").click();
    await read.reached();
    boundary.send.mockRejectedValueOnce(new Error("the settings file is read-only"));
    swatch("Violet").click();
    await vi.waitFor(() => expect(document.body.textContent).toContain("the settings file is read-only"));
    await read.release();
    expect(name()).toEqual(["Teal"]);
    expect(row(byId(list)).textContent).toContain("Accent color: Teal");
    expect(documentStyle()).toContain(palettes("standard", "teal").light.accent);
  });

  it("keeps a preview started while the earlier color was still being saved", async () => {
    await openCustom();
    const read = holdNextRead();
    type(picker(), "#336699");
    close(picker());
    await read.reached();
    type(picker(), "#222222");
    await settle();
    await read.release();
    expect(ui.accent).toBe("#336699");
    expect(sample("--accent")).toBe(palettes("standard", "#222222").light.accent);
  });

  it("writes nothing for Custom's starting color when an older custom color is refused late", async () => {
    await openCustom();
    let refuse!: (error: Error) => void;
    boundary.send.mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject; }));
    type(code(), "#336699");
    pressOn(code(), "Enter");
    await vi.waitFor(() => expect(refuse).toBeDefined());
    swatch("Teal").click();
    swatch("Custom color").click();
    expect(code().value).toBe(palettes("standard", "teal").light.accent);
    refuse(new Error("the settings file is read-only"));
    await vi.waitFor(() => expect(ui.accent).toBe("teal"));
    await settle();
    leave(code());
    await settle();
    expect(accentWrites()).toEqual([{ accent: "teal" }]);
  });

  it("ends the preview when Style changes while a named color is being saved", async () => {
    await openCustom();
    type(picker(), "#336699");
    await settle();
    expect(sample("--accent")).not.toBe("");
    const read = holdNextRead();
    swatch("Teal").click();
    await read.reached();
    option("appearance-background-list", "Modern").click();
    await settle();
    await read.release();
    expect(ui.accent).toBe("teal");
    expect(name()).toEqual(["Teal"]);
    expect(sample("--accent")).toBe("");
  });

  it.each(["Brass", "Reset to default"])(
    "closes the preview and code field without a write when %s changes nothing", async control => {
      await openCustom();
      type(picker(), "#336699");
      await settle();
      (control === "Brass" ? swatch("Brass") : reset("Accent color")).click();
      await settle();
      expect(commands).toEqual([]);
      expect(code()).toBeNull();
      expect(sample("--accent")).toBe("");
      expect(name()).toEqual(["Brass"]);
    });

  it("keeps the picker on the last valid color while the code is not one", async () => {
    await openCustom();
    const start = picker().value;
    expect(start).not.toBe("#000000");
    type(code(), "#12");
    expect(picker().value).toBe(start);
    leave(code());
    await settle();
    expect(picker().value).toBe(start);
  });

  it.each([false, true])("fills the field when the colors arrive late (typed first: %s)", async typed => {
    let arrive!: () => void;
    const arrived = new Promise<void>(resolve => { arrive = resolve; });
    boundary.query.mockImplementation(async (request: Query) => {
      if (typeof request !== "string" && "AccentColors" in request) await arrived;
      return answer(request);
    });
    await open();
    swatch("Custom color").click();
    expect(code().value).toBe("");
    if (typed) type(code(), "#12");
    arrive();
    await settle();
    const color = typed ? "#12" : palettes("standard", "brass").light.accent;
    expect(code().value).toBe(color);
    if (!typed) expect(picker().value).toBe(color);
  });

  it.each(["color", "colour", "highlight", "brand", "focus", "custom"])("is found by %s", word => {
    expect(searchSettings(word).map(e => e.id)).toContain("appearance.accent");
  });
});
