/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, PaneChromeSnapshot, Query, QueryResult, Row, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import { applyIcons, iconDefaults } from "../icons/iconSets";
import linea from "../../../../../docs/examples/linea-icons.json";
import offset from "../../../../../docs/examples/offset-icons.json";
import { openPathEdit } from "./pathEditFocus";
import { crumbMenuStep, fitHiddenCrumbs } from "./breadcrumbFit";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
const folders = vi.hoisted(() => ({
  capture: vi.fn(async () => ({ source: { pane: "right", tab: 3, route_generation: 1 }, other: { pane: "left", tab: 4, route_generation: 1 } })),
  open: vi.fn(async (): Promise<unknown> => ({ status: "opened" })),
}));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
vi.mock("../overlays/hotlist", () => ({ captureFolderContext: folders.capture, openFolder: folders.open }));
const { FilePanel } = await import("./FilePanel");

/**
 * UX-09: the breadcrumb bar. Long paths collapse leading ancestors into "…"
 * (a keyboard menu) instead of scrolling the current folder out of view; on
 * Windows the root crumb opens Locations; Ctrl+L (`ui.path_edit_open`) or a
 * click on the bar's empty space edits the path inline.
 */
const WINDOWS_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/131.0";
const segments = ["C", "Users", "Irena", "AppData", "Local", "Temp", "quickthorn-ux-ev"];
const crumbs = [{ label: "/", target: "/" }, ...segments.map((label, at) => ({ label, target: "/" + segments.slice(0, at + 1).join("/") }))];
const parent: Row = { name: "..", is_parent: true, is_dir: true, is_hidden: false, is_symlink: false, selected: false, size: 0 };
let dispose: (() => void) | undefined;
let current: WindowResult;
let chromeSnapshot: PaneChromeSnapshot;
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
/** Each visible crumb is 60px wide in a 260px bar. */
const CRUMB = 60;
const BAR = 260;

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  Object.defineProperty(navigator, "userAgent", { value: WINDOWS_UA, configurable: true });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get(this: HTMLElement) { return this.tagName === "NAV" ? BAR : 0; } });
  Object.defineProperty(HTMLElement.prototype, "scrollWidth", { configurable: true, get(this: HTMLElement) {
    if (this.tagName !== "NAV") return 0;
    return [...this.querySelectorAll(":scope > button")].filter((el) => !(el as HTMLElement).hidden).length * CRUMB;
  } });
  current = { source_id: 7, generation: 1, complete: true, enumeration_phase: "Complete", total: 0, has_parent_entry: true, cursor_index: 0, rows: [parent] };
  chromeSnapshot = { path: crumbs.at(-1)!.target, provider_kind: "Local", provider_label: "Local", breadcrumbs: crumbs, sort_key: "Name", sort_direction: "Asc", filter: null };
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chromeSnapshot };
    return { Window: current };
  });
  folders.open.mockClear();
  folders.open.mockImplementation(async () => ({ status: "opened" }));
});
afterEach(() => {
  dispose?.(); applyIcons(iconDefaults); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals();
  delete (navigator as { userAgent?: string }).userAgent;
  delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
  delete (HTMLElement.prototype as { scrollWidth?: number }).scrollWidth;
});

function mount() {
  const onDriveMenu = vi.fn();
  const folderMenu = vi.fn();
  const navigate: Command[] = [];
  const send = vi.fn(async (command: Command) => { navigate.push(command); return null; });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, total: 0, side: "right", chromeIdentity: "folder-a", revision: 0,
    commandGateway: new CoreCommandGateway(send),
    refreshWorkspace: vi.fn(async () => ({ active_side: "right", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot)),
    onDriveMenu, onFavorites: vi.fn(), onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(),
    onContextMenu: vi.fn(), onBackgroundClick: vi.fn(), onBackgroundContextMenu: folderMenu, onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host);
  const $ = <T extends HTMLElement>(selector: string) => host.querySelector<T>(selector);
  return { host, onDriveMenu, folderMenu, navigate, $, list: () => $<HTMLElement>(".panel__scroller")! };
}
const key = (target: Element, name: string) => target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));

describe("breadcrumb bar (UX-09)", () => {
  it.each(["System", "Network", "Archive"] as const)("checks Space usage availability on the right %s pane", async kind => {
    chromeSnapshot.provider_kind = kind;
    const { $, navigate } = mount(); await settle();
    $<HTMLButtonElement>('[data-testid="pane-right-view"]')!.click();
    const usage = [...document.querySelectorAll<HTMLElement>('[role="menuitemradio"]')]
      .find(item => item.textContent === "Space usage");
    if (kind !== "System") {
      expect(usage).toBeUndefined();
      return;
    }
    expect(usage).toBeDefined();
    usage!.click(); await settle();
    expect(navigate.slice(0, 2)).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 3 } } },
      { Execute: { id: "view.space_usage" } },
    ]);
  });

  it("chooses a view for the clicked pane and leaves the current mode alone", async () => {
    const { $, navigate, list } = mount(); await settle();
    const button = $<HTMLButtonElement>('[data-testid="pane-right-view"]')!;
    expect(button.getAttribute("aria-label")).toContain("Details");
    button.click();
    expect([...document.querySelectorAll('[role="menuitemradio"]')].map(item => item.textContent))
      .toEqual(["Details", "Compact", "Tiles", "Thumbnails", "Timeline", "Grouped", "Space usage"]);
    expect($('[role="menuitemradio"][aria-checked="true"]')?.textContent).toBe("Details");
    $('[role="menuitemradio"][aria-checked="true"]')!.click();
    expect(navigate).toEqual([]);
    expect(key(button, "ArrowDown")).toBe(false);
    await settle();
    key(document.activeElement!, "ArrowDown");
    expect(document.activeElement?.textContent).toBe("Compact");
    key(document.activeElement!, "Escape");
    expect(document.activeElement).toBe(button);
    button.click();
    $('[role="menuitemradio"][aria-checked="false"]')!.click();
    await settle();
    expect(navigate.slice(0, 2)).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 3 } } },
      { Execute: { id: "view.compact" } },
    ]);
    expect(document.activeElement).toBe(list());
  });

  it("repaints visible rows and tiles when icon preferences change, keeping links distinct", async () => {
    current = { ...current, total: 2, rows: [parent, { ...parent, name: "notes.pdf", is_parent: false, is_dir: false },
      { ...parent, name: "link", is_parent: false, is_symlink: true }],
      thumbnails: { size: "medium", cells: [null, null, null] } };
    const { host } = mount(); await settle();
    expect(host.querySelectorAll('[data-icon-role=pdf][data-icon-set=outline]')).toHaveLength(2);
    applyIcons({ ...iconDefaults, file_icon_set: "prism" });
    await settle();
    expect(host.querySelectorAll('[data-icon-role=pdf][data-icon-set=prism]')).toHaveLength(2);
    for (const set of ["linea", "offset"] as const) {
      applyIcons({ ...iconDefaults, file_icon_set: set });
      await settle();
      const pdf = { linea, offset }[set].pdf;
      const paths = host.querySelectorAll('[data-icon-role=pdf] path');
      expect([...paths].map(path => path.getAttribute("d"))).toEqual([pdf, pdf]);
    }
    expect(host.querySelector('[data-icon-role=folder]')).toBeNull();
    applyIcons({ ...iconDefaults, file_icon_set: "system" });
    await settle();
    // Until Windows answers, or if it has no icon, the row keeps Quickthorn's
    // coloured artwork. The tile keeps its extension sheet.
    expect(host.querySelectorAll('[data-icon-role=pdf][data-icon-set=system]')).toHaveLength(1);
    expect(host.querySelector(".row__thumb svg text")?.textContent).toBe("PDF");
  });

  it.each(["small", "medium", "large"] as const)("uses scalable type art for %s tiles without previews", async size => {
    current = { ...current, total: 1, rows: [parent, { ...parent, name: "notes.pdf", is_parent: false, is_dir: false }],
      thumbnails: { size, cells: [null, null] } };
    const { $ } = mount(); await settle();
    expect($(".row__thumb svg text")?.textContent).toBe("PDF");
    expect($(".row__thumb img")).toBeNull();
    expect($('[data-testid="pane-right-view"]')?.getAttribute("aria-label")).toContain("Thumbnails");
  });

  it.each(["Enter", " "])("folder menu consumes %s before it reaches the cursor row", async keyName => {
    const { $, folderMenu } = mount(); await settle();
    const button = $<HTMLButtonElement>('[data-testid="pane-right-folder-menu"]')!;
    expect(key(button, keyName)).toBe(false);
    expect(folderMenu).toHaveBeenCalledTimes(1);
  });
  it("opens the same folder scope from the toolbar, current crumb and pane footer", async () => {
    const { $, folderMenu, list } = mount(); await settle();
    const button = $<HTMLButtonElement>('[data-testid="pane-right-folder-menu"]')!;
    button.getBoundingClientRect = () => new DOMRect(220, 30, 24, 24);
    button.click();
    expect(folderMenu).toHaveBeenCalledWith(expect.objectContaining({ origin: button, anchor: { x: 220, y: 54 } }));
    for (const selector of ['[aria-current="location"]', '.panel__footer-summary']) {
      const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 120, clientY: 72 });
      $(selector)!.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(folderMenu).toHaveBeenLastCalledWith(expect.objectContaining({ origin: list(), anchor: { x: 120, y: 72 } }));
    }
    $('nav button[data-target="/"]')!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
    expect(folderMenu).toHaveBeenCalledTimes(3);
    for (const [intent] of folderMenu.mock.calls) {
      expect(intent.source).toEqual({ pane: "right", tab: 3, source_id: 7, generation: 1, fallback_index: null });
    }
  });
  it("fits by hiding the fewest leading ancestors, never the root or the current folder", () => {
    expect(fitHiddenCrumbs(8, (hidden) => (8 - hidden) * CRUMB <= BAR)).toBe(4);
    expect(fitHiddenCrumbs(8, () => false)).toBe(6);
    expect(fitHiddenCrumbs(2, () => false)).toBe(0);
    expect(crumbMenuStep("ArrowDown", 2, 3)).toBe(0);
    expect(crumbMenuStep("ArrowUp", 0, 3)).toBe(2);
    expect(crumbMenuStep("a", 0, 3)).toBeNull();
  });

  it("collapses leading ancestors into a … menu that keeps the current folder visible", async () => {
    const panel = mount(); await settle();
    const nav = panel.$("nav.panel__breadcrumbs")!;
    expect(nav.scrollWidth).toBeLessThanOrEqual(nav.clientWidth);
    const current = panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-7"]')!;
    expect(current.hidden).toBe(false);
    expect(current.textContent).toBe("quickthorn-ux-ev");
    expect(panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-0"]')!.hidden).toBe(false);
    const more = panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-more"]')!;
    expect(more).not.toBeNull();
    // Four 60px buttons fit in 260px: root, …, Temp and quickthorn-ux-ev.
    expect(panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-5"]')!.hidden).toBe(true);
    expect(panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-6"]')!.hidden).toBe(false);

    // Keyboard: ArrowDown opens the menu on its first hidden ancestor, Esc returns.
    more.focus(); key(more, "ArrowDown"); await settle();
    const items = [...panel.host.querySelectorAll<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-menu"] [role="menuitem"]')];
    expect(items.map((item) => item.textContent)).toEqual(["C:\\", "C:\\Users", "C:\\Users\\Irena", "C:\\Users\\Irena\\AppData", "C:\\Users\\Irena\\AppData\\Local"]);
    expect(document.activeElement).toBe(items[0]);
    key(items[0]!, "ArrowUp"); expect(document.activeElement).toBe(items[4]);
    key(items[4]!, "Escape"); await settle();
    expect(panel.$('[data-testid="pane-right-breadcrumb-menu"]')).toBeNull();
    expect(document.activeElement).toBe(more);
    expect(more.getAttribute("aria-expanded")).toBe("false");
  });

  it("keeps collapsing while the shrinkable current folder is clipped (native check 2026-11-21)", async () => {
    // Real layout: the current crumb may shrink (min-width 0), so it absorbs
    // the overflow and the nav itself never reports scrollWidth > clientWidth.
    // At 1280px the bar stopped one ancestor early and showed "sandbox > wo".
    const visible = (nav: Element) => [...nav.querySelectorAll(":scope > button")].filter((el) => !(el as HTMLElement).hidden).length * CRUMB;
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get(this: HTMLElement) {
      if (this.tagName === "NAV") return BAR;
      if (this.getAttribute("aria-current") === "location") return Math.max(0, CRUMB - Math.max(0, visible(this.parentElement!) - BAR));
      return 0;
    } });
    Object.defineProperty(HTMLElement.prototype, "scrollWidth", { configurable: true, get(this: HTMLElement) {
      if (this.tagName === "NAV") return Math.min(visible(this), BAR);
      if (this.getAttribute("aria-current") === "location") return CRUMB;
      return 0;
    } });
    const panel = mount(); await settle();
    const current = panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-7"]')!;
    expect(current.scrollWidth).toBeLessThanOrEqual(current.clientWidth);
    // Same fit as unclipped measurement: root, …, Temp and quickthorn-ux-ev.
    expect(panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-5"]')!.hidden).toBe(true);
    expect(panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-6"]')!.hidden).toBe(false);
  });

  it("opens Locations from the Windows root crumb instead of a missing /", async () => {
    const panel = mount(); await settle();
    panel.$<HTMLButtonElement>('[data-testid="pane-right-breadcrumb-0"]')!.click();
    await settle();
    expect(panel.onDriveMenu).toHaveBeenCalledTimes(1);
  });

  it("Ctrl+L edits the native path; Enter opens it through core's folder resolver", async () => {
    const panel = mount(); await settle();
    expect(openPathEdit("right")).toBe(true); await settle();
    const input = panel.$<HTMLInputElement>('[data-testid="pane-right-path-input"]')!;
    expect(input.value).toBe("C:\\Users\\Irena\\AppData\\Local\\Temp\\quickthorn-ux-ev");
    expect(document.activeElement).toBe(input);
    expect(input.selectionStart).toBe(0);
    expect(input.selectionEnd).toBe(input.value.length);
    expect(panel.$<HTMLElement>("nav.panel__breadcrumbs")!.hidden).toBe(true);

    input.value = "D:\\data"; input.dispatchEvent(new Event("input", { bubbles: true }));
    key(input, "Enter"); await settle();
    expect(folders.open).toHaveBeenCalledWith(expect.objectContaining({ destination: { path: "D:\\data" }, mode: "current" }));
    expect(panel.$('[data-testid="pane-right-path-input"]')).toBeNull();
    expect(document.activeElement).toBe(panel.list());
  });

  it("a refused path stays editable with the reason inline; Esc cancels back to the rows", async () => {
    folders.open.mockImplementation(async () => { throw new CoreError({ kind: "Vfs", reason: "path not found: /C/nope", target: "/C/nope", action: null } as never); });
    const panel = mount(); await settle();
    panel.$<HTMLElement>("nav.panel__breadcrumbs")!.click(); await settle();
    const input = panel.$<HTMLInputElement>('[data-testid="pane-right-path-input"]')!;
    input.value = "C:\\nope"; input.dispatchEvent(new Event("input", { bubbles: true }));
    key(input, "Enter"); await settle();
    expect(panel.$('[data-testid="pane-right-path-error"]')?.textContent).toBe("path not found: C:\\nope");
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(input.value).toBe("C:\\nope");
    key(input, "Escape"); await settle();
    expect(panel.$('[data-testid="pane-right-path-input"]')).toBeNull();
    expect(document.activeElement).toBe(panel.list());
  });
});
