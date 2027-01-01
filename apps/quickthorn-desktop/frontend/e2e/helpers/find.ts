/**
 * Shared helpers for the expanded-Find native acceptance specs
 * (workspace-find-redesign tasks 7.8 and 5.2): `find-saved-searches`,
 * `find-criteria-coverage`, `find-preview-layout`, `find-form-jump`,
 * `find-failed-root` and `find-lifecycle`.
 *
 * The fixture is generated here, so every expected number is derived from
 * the files written below — never typed into a spec:
 *
 *   listing/ (the launch root)
 *     docs/guide.txt        "…needle…" on line 2
 *     docs/readme.md
 *     docs/sub/deep.txt     "…needle…" on line 3
 *     src/main.rs, src/util.rs        (util.rs holds the needle)
 *     build/out.txt         needle — a folder the exclusion tests prune
 *     node_modules/pkg/dep.txt        needle — likewise
 *     data/latin1.txt       invalid UTF-8: a content search cannot read it
 *     blobs/blob-00..59.bin 60 binary files (NUL byte): skipped by a content
 *                           search, more than one page of skipped details
 *   extra/                  a second search folder outside the listing
 *     other.txt, nested/deep2.txt
 *   bulk/                   (only when a spec asks: {@link createBulkTree}) a
 *                           tree a content search needs seconds to read, so
 *                           Stop and hide can land while it runs
 *
 * Domain outcomes are read from core through the same `run_query` bridge the
 * webview uses (FindStatus / Find / FindResults / FindSkipped), and from the
 * files the app writes (saved-searches.json and its recent-history sibling),
 * so a spec asserts what happened, not only what the page says.
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 */
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import type { BrowserPageAdapter, TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "../fixtures.ts";
import type { SmokeFixture } from "./fixture.ts";

export const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
export const ATTACH_TIMEOUT_MS = 45_000;
export const ASSERT_TIMEOUT_MS = 30_000;

/** Files the name search `*.txt` finds under the launch root, by relative path. */
export const TXT_UNDER_ROOT = [
  "build/out.txt",
  "data/latin1.txt",
  "docs/guide.txt",
  "docs/sub/deep.txt",
  "node_modules/pkg/dep.txt",
] as const;
/** Files the content search `needle` finds under the launch root. */
export const NEEDLE_UNDER_ROOT = [
  "build/out.txt",
  "docs/guide.txt",
  "docs/sub/deep.txt",
  "node_modules/pkg/dep.txt",
  "src/util.rs",
] as const;
export const BINARY_FILE_COUNT = 60;
/** The `docs/guide.txt` line that carries the needle (1-based). */
export const GUIDE_NEEDLE_LINE = 2;

export interface FindFixture extends SmokeFixture {
  /** A second search folder next to the listing (holds `other.txt`, `nested/deep2.txt`). */
  extra: string;
  /** What `QUICKTHORN_SAVED_SEARCHES_FILE` points at (see helpers/app.ts). */
  savedFile: string;
  /** Recent-search history: the saved-searches file's sibling. */
  recentFile: string;
}

export async function createFindFixture(): Promise<FindFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-find-"));
  const root = join(isolation, "listing");
  const extra = join(isolation, "extra");
  const put = async (base: string, relative: string, body: string | Buffer) => {
    const file = join(base, relative);
    await mkdir(join(file, ".."), { recursive: true });
    await writeFile(file, body);
  };

  await put(root, "docs/guide.txt", "guide\nthe needle is here on line two\n");
  await put(root, "docs/readme.md", "# readme\n");
  await put(root, "docs/sub/deep.txt", "deep\ndeeper\nthe needle deep down\n");
  await put(root, "src/main.rs", "fn main() {}\n");
  await put(root, "src/util.rs", "fn needle() {}\n");
  await put(root, "build/out.txt", "build output with a needle\n");
  await put(root, "node_modules/pkg/dep.txt", "dependency needle\n");
  await put(root, "data/latin1.txt", Buffer.from([0xff, 0xfe, 0xfd, 0x0a, 0xc3, 0x28]));
  for (let i = 0; i < BINARY_FILE_COUNT; i += 1) {
    await put(root, `blobs/blob-${String(i).padStart(2, "0")}.bin`, Buffer.from([0x00, 0x01, 0x02, 0x6e, 0x65]));
  }
  await put(extra, "other.txt", "other needle\n");
  await put(extra, "nested/deep2.txt", "deep two\n");

  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  return {
    root,
    entryNames: ["blobs", "build", "data", "docs", "node_modules", "src"],
    isolation,
    settingsFile,
    extra,
    savedFile: join(isolation, "saved-searches.json"),
    recentFile: join(isolation, "saved-searches.recent.json"),
  };
}

/**
 * The main window's page, once the panes have rows (no placeholder frontend).
 * The fixture's `tauriPage` is typed as a Tauri page or the browser adapter
 * (`waitForWindow` exists only on the former); these specs run in tauri mode.
 */
export async function attachMainWindow(fixturePage: TauriPage | BrowserPageAdapter): Promise<TauriPage> {
  const tauriPage = fixturePage as TauriPage;
  const page = await tauriPage.waitForWindow((window) => window.label === "main" || Boolean(window.visible), {
    timeout: 60_000,
  });
  expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toBeVisible({ timeout: 30_000 });
  return page;
}

/** One saved-search entry as stored on disk. */
export interface StoredSearch {
  name: string;
  criteria: Record<string, unknown>;
}

/** Drives the Find dialog and reads core's answers for one desktop page. */
export class FindDriver {
  constructor(readonly page: TauriPage) {}

  static sel(id: string): string {
    return `[data-testid="${id}"]`;
  }

  tid(id: string) {
    return this.page.locator(FindDriver.sel(id));
  }

  async text(id: string): Promise<string> {
    return (((await this.page.locator(FindDriver.sel(id)).textContent()) ?? "").replace(/\s+/g, " ")).trim();
  }

  async count(id: string): Promise<number> {
    return this.page.locator(FindDriver.sel(id)).count();
  }

  /** `run_query` through the webview's own bridge — core's authoritative answer. */
  async query<T = any>(query: unknown): Promise<T> {
    return (await this.page.evaluate(
      `window.__TAURI_INTERNALS__.invoke("run_query", {query: ${JSON.stringify(query)}})`,
    )) as T;
  }

  async status(): Promise<any> {
    return (await this.query({ FindStatus: {} })).FindStatus;
  }

  /** Every hit of the current search in discovery order (core paths). */
  async hits(): Promise<string[]> {
    const found = await this.query({ Find: { offset: 0, len: 500 } });
    return found.Find.window.rows.map((row: { name: string }) => row.name);
  }

  async rowCount(): Promise<number> {
    return (await this.page.evaluate(
      `document.querySelectorAll('[data-testid="find-results"] [role="option"]').length`,
    )) as number;
  }

  async activeTestId(): Promise<string | null> {
    return (await this.page.evaluate(`document.activeElement?.getAttribute("data-testid") ?? null`)) as string | null;
  }

  async footer(): Promise<string> {
    return this.text("find-footer");
  }

  /** Wait until the footer's text matches `pattern` (a RegExp source). */
  async waitFooter(pattern: RegExp, timeout = ASSERT_TIMEOUT_MS): Promise<void> {
    await this.page.waitForFunction(
      `new RegExp(${JSON.stringify(pattern.source)}).test(document.querySelector('[data-testid="find-footer"]')?.textContent ?? "")`,
      timeout,
    );
  }

  /** The search has ended, however it ended. */
  /** Core's current search, or null before the first one (core refuses the question). */
  private async session(): Promise<number | null> {
    return this.status().then((status) => status.session ?? null, () => null);
  }

  /** Press Search and wait until core has started that search. */
  async start(): Promise<void> {
    const before = await this.session();
    await this.tid("find-start").click();
    await expect
      .poll(() => this.session(), {
        timeout: ASSERT_TIMEOUT_MS,
        message: "Search never started a new search",
      })
      .not.toBe(before);
  }

  /** Wait until the footer says core's current search ended, not an earlier one. */
  async waitIdle(): Promise<void> {
    const session = await this.session();
    await this.page.waitForFunction(
      `document.querySelector('[data-testid="find-footer"]')?.getAttribute("data-session") === ${JSON.stringify(String(session))}`,
      ASSERT_TIMEOUT_MS,
    );
    await this.waitFooter(/^(Complete|Finished|No matches|Stopped|Failed)/);
  }

  async waitFeedback(tone: "success" | "error", pattern?: RegExp): Promise<string> {
    await this.page.waitForFunction(
      `(() => { const el = document.querySelector('[data-testid="find-saved-feedback"]'); return el != null && el.getAttribute("data-tone") === ${JSON.stringify(
        tone,
      )}${pattern ? ` && new RegExp(${JSON.stringify(pattern.source)}, ${JSON.stringify(pattern.flags)}).test(el.textContent ?? "")` : ""}; })()`,
      ASSERT_TIMEOUT_MS,
    );
    return this.text("find-saved-feedback");
  }

  async open(): Promise<void> {
    if ((await this.count("find-overlay")) > 0) return;
    await this.page.keyboard.press("Alt+F7");
    await expect(this.tid("find-overlay"), "Alt+F7 did not open Find").toBeVisible({ timeout: 15_000 });
  }

  async close(): Promise<void> {
    if ((await this.count("find-overlay")) === 0) return;
    await this.tid("find-close").click();
    await expect(this.tid("find-overlay")).toHaveCount(0, { timeout: 10_000 });
  }

  async goto(tab: "search" | "advanced" | "saved"): Promise<void> {
    await this.tid(tab === "search" ? "find-tab-search" : tab === "saved" ? "find-tab-saved" : "find-advanced-toggle").click();
  }

  /** Every criterion back to its default (results are kept by design). */
  async reset(): Promise<void> {
    await this.open();
    await this.goto("saved");
    await this.tid("find-reset-criteria").click();
    await this.goto("search");
  }

  /** Fill Search-page fields and press Search; waits for the search to end. */
  async search(fields: { name?: string; content?: string; root?: string }, wait = true): Promise<void> {
    if (fields.root != null) await this.tid("find-root-input").fill(fields.root);
    await this.tid("find-name-input").fill(fields.name ?? "");
    await this.tid("find-content-input").fill(fields.content ?? "");
    await this.start();
    if (wait) await this.waitIdle();
  }

  /** Add a folder to the custom list the way a user does. */
  async addRoot(path: string): Promise<void> {
    await this.tid("find-root-input").fill(path);
    await this.tid("find-root-add").click();
  }

  savedRow(name: string) {
    return this.page.locator(`[data-testid="find-saved-row"][data-name=${JSON.stringify(name)}]`);
  }

  // ------------------------------------------------ lifecycle (task 5.2)
  //
  // Hide / reopen / stop / feed / close-results steps, and the core reads that
  // say what they did: every one of these is asserted against core's own
  // answers (`Workspace`, `PaneChrome`, `ListWindow`, `TabHistory`,
  // `FindStatus`), not against page text alone.

  /** Send a command the way the webview does (`dispatch_command` → `Execute`). */
  async execute(id: string, args: unknown = null): Promise<void> {
    const argument = args == null ? "" : `, args: ${JSON.stringify(args)}`;
    await this.page.evaluate(
      `window.__TAURI_INTERNALS__.invoke("dispatch_command", {command: {Execute: {id: ${JSON.stringify(id)}${argument}}}})`,
    );
  }

  /** `Command::Navigate` for the active pane (one history entry). */
  async navigate(path: string): Promise<void> {
    await this.page.evaluate(
      `window.__TAURI_INTERNALS__.invoke("dispatch_command", {command: {Navigate: {path: ${JSON.stringify(path)}}}})`,
    );
  }

  async workspace(): Promise<any> {
    return (await this.query("Workspace")).Workspace;
  }

  async activeSide(): Promise<Side> {
    return (await this.workspace()).active_side as Side;
  }

  /** The active tab's opaque ID in one column. */
  async tabOf(side: Side): Promise<number> {
    return (await this.workspace())[side].active_tab as number;
  }

  async chrome(tab: number): Promise<any> {
    return (await this.query({ PaneChrome: { tab } })).PaneChrome;
  }

  async listWindow(tab: number, len = 200): Promise<any> {
    return (await this.query({ ListWindow: { tab, offset: 0, len } })).Window;
  }

  /** Make `side` the active pane (Tab), and wait until core says so. */
  async activateSide(side: Side): Promise<void> {
    if ((await this.activeSide()) === side) return;
    await this.page.keyboard.press("Tab");
    await expect
      .poll(() => this.activeSide(), { timeout: ASSERT_TIMEOUT_MS, message: `Tab never made the ${side} pane active` })
      .toBe(side);
  }

  /** The launch folder as core's logical path (the left pane's, before anything moves). */
  async launchPath(): Promise<string> {
    return (await this.chrome(await this.tabOf("left"))).path as string;
  }

  /**
   * One tab's directory state as core reports it: path, filter, sort, every
   * row's name and selection, the cursor row and — only for the ACTIVE
   * pane's tab, the one `Query::TabHistory` can name — its history stacks.
   */
  async directoryState(side: Side): Promise<DirectoryState> {
    const tab = await this.tabOf(side);
    const chrome = await this.chrome(tab);
    const window = await this.listWindow(tab);
    const rows = (window.rows as Array<{ name: string; selected: boolean }>).map((row) => ({
      name: row.name,
      selected: row.selected,
    }));
    const cursorIndex = (window.cursor_index ?? null) as number | null;
    const history =
      (await this.activeSide()) === side ? ((await this.query("TabHistory")).TabHistory as DirectoryState["history"]) : null;
    return {
      tab,
      listingKind: chrome.listing_kind as string,
      path: chrome.path as string,
      filter: (chrome.filter ?? null) as string | null,
      sort: [chrome.sort_key as string, chrome.sort_direction as string],
      source: window.source_id as number,
      rows,
      cursorIndex,
      cursorName: cursorIndex == null ? null : (rows[cursorIndex]?.name ?? null),
      history,
    };
  }

  /**
   * Give `side` real directory state to preserve: it opens `folder` (one
   * history entry), sorts by name descending, filters, selects one row that
   * is not the cursor row and puts the cursor on the last row. Leaves that
   * pane ACTIVE; the caller switches away when it needs it inactive.
   */
  async prepareDirectory(side: Side, folder: string, filterPattern: string): Promise<DirectoryState> {
    await this.activateSide(side);
    const tab = await this.tabOf(side);
    await this.navigate(folder);
    await expect
      .poll(async () => (await this.chrome(tab)).path, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(folder);
    // Commands that act on rows need the listing to have landed.
    await expect
      .poll(async () => (await this.listWindow(tab)).complete, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(true);
    await this.execute("view.sort", { key: "Name", direction: "Desc" });
    await this.execute("nav.quick_filter", { pattern: filterPattern });
    await expect
      .poll(async () => (await this.chrome(tab)).filter, { timeout: ASSERT_TIMEOUT_MS })
      .toBe(filterPattern);
    const rows = (await this.listWindow(tab)).rows as Array<{ name: string }>;
    // Row 0 is the parent row, which cannot be marked.
    expect(rows.length, "the prepared pane needs at least two entries to tell selection from cursor").toBeGreaterThan(2);
    await this.execute("select.clear");
    await this.execute("select.toggle_at", { index: 1 });
    await this.execute("cursor.to", { index: rows.length - 1 });
    const state = await this.directoryState(side);
    expect(state.rows.filter((row) => row.selected).map((row) => row.name), "one row is selected").toHaveLength(1);
    expect(state.cursorIndex, "the cursor is on the last row").toBe(rows.length - 1);
    return state;
  }

  /** Every criterion of the Search page back to defaults, then run a search that ends. */
  async searchFresh(fields: { name?: string; content?: string; root?: string }): Promise<any> {
    await this.open();
    await this.reset();
    await this.search(fields);
    return this.status();
  }

  /** The Search/Stop button's words: "Search" or "Stop search". */
  async searchButton(): Promise<string> {
    return this.text("find-start");
  }

  /**
   * Start a search and stop it while its walk is still running (a search over
   * `fields.root` that is slow enough to catch). Each attempt that finishes
   * before Stop can land is discarded by starting again; the returned status
   * always has `outcome: "stopped"`. Throws when no attempt could be caught,
   * so a fast machine cannot turn this into a false green.
   */
  async searchAndStop(fields: { name?: string; content?: string; root?: string }, attempts = 6): Promise<any> {
    for (let attempt = 1; attempt <= attempts; attempt += 1) {
      await this.search(fields, false);
      if (!(await this.waitRunning())) continue;
      // The button follows core a moment later; the walk may end before that.
      let showsStop = false;
      while (!showsStop && !(await this.status()).complete) {
        showsStop = /Stop search/.test(await this.searchButton());
      }
      if (!showsStop) continue;
      await this.tid("find-start").click();
      await this.waitIdle();
      const status = await this.status();
      if (status.outcome === "stopped") return status;
    }
    throw new Error(`no attempt caught the search while it ran (${attempts} tries): make the bulk tree bigger`);
  }

  /** True once core reports a running search that has at least one hit; false if it ended first. */
  async waitRunning(timeoutMs = ASSERT_TIMEOUT_MS): Promise<boolean> {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const status = await this.status();
      if (status.complete) return false;
      if (status.total > 0) return true;
      await new Promise((resolve) => setTimeout(resolve, 15));
    }
    throw new Error("the search neither found a hit nor ended");
  }

  /**
   * Hide the dialog. `escape` is the real Escape key where the webview
   * honours it; the native dialog's cancel does not fire for synthetic keys
   * on WebKitGTK (see find-form-jump's harness note), so there the step falls
   * back to Alt+F7, which the dialog's own key handler owns, and records the
   * limit as a test annotation instead of hiding it.
   */
  async hide(how: "x" | "footer" | "escape" | "altf7"): Promise<void> {
    await expect(this.tid("find-overlay")).toBeVisible({ timeout: 10_000 });
    if (how === "x") await this.tid("find-close").click();
    else if (how === "footer") await this.tid("find-cancel").click();
    else if (how === "altf7") await this.page.keyboard.press("Alt+F7");
    else {
      await this.page.keyboard.press("Escape");
      const hidden = await this.page
        .waitForFunction(`document.querySelector('[data-testid="find-overlay"]') == null`, 3_000)
        .then(() => true, () => false);
      if (!hidden) {
        test.info().annotations.push({
          type: "harness-limit",
          description: "synthetic Escape did not run the native dialog cancel; hid with Alt+F7 instead (Escape is proven by the Windows drive)",
        });
        await this.page.keyboard.press("Alt+F7");
      }
    }
    await expect(this.tid("find-overlay"), `${how} did not hide the dialog`).toHaveCount(0, { timeout: 10_000 });
  }

  /** The statusbar's background-search line, or null while none shows. */
  async background(): Promise<string | null> {
    return (await this.count("find-background")) === 0 ? null : this.text("find-background");
  }

  async waitBackground(pattern: RegExp): Promise<string> {
    await this.page.waitForFunction(
      `new RegExp(${JSON.stringify(pattern.source)}).test(document.querySelector('[data-testid="find-background"]')?.textContent ?? "")`,
      ASSERT_TIMEOUT_MS,
    );
    return (await this.background()) ?? "";
  }

  /** Reopen from the statusbar and wait for the dialog. */
  async reopen(): Promise<void> {
    await this.tid("find-background-reopen").click();
    await expect(this.tid("find-overlay"), "Reopen did not show the dialog").toBeVisible({ timeout: 15_000 });
  }

  /** Show in pane (the ACTIVE pane's active tab); the dialog hides and the pane shows the hits. */
  async feed(): Promise<void> {
    await this.tid("find-feed").click();
    await expect(this.tid("find-overlay")).toHaveCount(0, { timeout: 15_000 });
  }

  paneStrip(side: Side) {
    return this.tid(`pane-${side}-find-strip`);
  }

  /** The fed pane's rows as `[name, relative location]` from the DOM. */
  async fedRows(side: Side): Promise<Array<[string, string]>> {
    return JSON.parse(
      (await this.page.evaluate(`JSON.stringify(Array.from(
        document.querySelectorAll('[data-testid="pane-${side}-rows"] .row--hit'),
        (row) => [
          (row.querySelector(".row__hit-name")?.textContent ?? "").trim(),
          (row.querySelector(".row__location")?.textContent ?? "").trim(),
        ],
      ))`)) as string,
    ) as Array<[string, string]>;
  }

  /** Click the fed pane's Close results and wait until core shows that tab's directory again. */
  async closeResults(side: Side, tab: number): Promise<void> {
    await this.tid(`pane-${side}-find-close`).click();
    await expect
      .poll(async () => (await this.chrome(tab)).listing_kind, { timeout: ASSERT_TIMEOUT_MS })
      .toBe("directory");
  }

  /** Percent of each named control that is visible now and whether it is reachable by scrolling. */
  async reach(): Promise<LayoutReach> {
    return (await this.page.evaluate(LAYOUT_REACH_SCRIPT)) as LayoutReach;
  }
}

export interface LayoutReach {
  visibleNow: Record<string, number | null>;
  reachable: Record<string, boolean | null>;
  dialog: [number, number];
  dialogFits: boolean;
  dialogScrollsSideways: boolean;
  fontSize: string;
}

/**
 * A control is *reachable* when a user can bring it fully into view: the
 * scrollers (overflow auto/scroll) may be scrolled, but a container that
 * clips without scrolling (overflow hidden) cannot be moved by a user, so a
 * control that only appears after scrolling one of those is not reachable.
 */
export const LAYOUT_REACH_SCRIPT = `(() => {
  const shown = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.height === 0) return 0;
    let { left, right, top, bottom } = r;
    left = Math.max(left, 0); top = Math.max(top, 0);
    right = Math.min(right, innerWidth); bottom = Math.min(bottom, innerHeight);
    for (let a = el.parentElement; a; a = a.parentElement) {
      const s = getComputedStyle(a);
      if (s.overflowX === "visible" && s.overflowY === "visible") continue;
      const b = a.getBoundingClientRect();
      if (s.overflowX !== "visible") { left = Math.max(left, b.left); right = Math.min(right, b.right); }
      if (s.overflowY !== "visible") { top = Math.max(top, b.top); bottom = Math.min(bottom, b.bottom); }
    }
    const area = Math.max(0, right - left) * Math.max(0, bottom - top);
    return Math.round((area / (r.width * r.height)) * 100);
  };
  const reachable = (el) => {
    const hidden = [];
    for (let a = el.parentElement; a; a = a.parentElement) {
      const s = getComputedStyle(a);
      if (/(hidden|clip)/.test(s.overflowX) || /(hidden|clip)/.test(s.overflowY)) hidden.push([a, a.scrollLeft, a.scrollTop]);
    }
    el.scrollIntoView({ block: "nearest", inline: "nearest" });
    const moved = hidden.filter(([a, l, t]) => a.scrollLeft !== l || a.scrollTop !== t);
    for (const [a, l, t] of hidden) { a.scrollLeft = l; a.scrollTop = t; }
    return moved.length === 0 && shown(el) >= 98;
  };
  const dlg = document.querySelector('[data-testid="find-overlay"]');
  const d = dlg.getBoundingClientRect();
  const controls = {
    title: ".find-overlay__header h2",
    close: '[data-testid="find-close"]',
    status: '[data-testid="find-footer"]',
    search: '[data-testid="find-start"]',
    preview: '[data-testid="find-preview-toggle"]',
    copyPath: '[data-testid="find-copy-path"]',
    showInPane: '[data-testid="find-feed"]',
    jump: '[data-testid="find-jump"]',
    pagePrev: '[data-testid="find-page-prev"]',
    pageNext: '[data-testid="find-page-next"]',
  };
  const visibleNow = {};
  for (const [name, sel] of Object.entries(controls)) {
    const el = document.querySelector(sel);
    visibleNow[name] = el instanceof HTMLElement ? shown(el) : null;
  }
  const reach = {};
  for (const [name, sel] of Object.entries(controls)) {
    const el = document.querySelector(sel);
    reach[name] = el instanceof HTMLElement ? reachable(el) : null;
  }
  return {
    visibleNow,
    reachable: reach,
    dialog: [Math.round(d.width), Math.round(d.height)],
    dialogFits: d.left >= -0.5 && d.top >= -0.5 && d.right <= innerWidth + 0.5 && d.bottom <= innerHeight + 0.5,
    dialogScrollsSideways: dlg.scrollWidth > dlg.clientWidth + 1,
    fontSize: getComputedStyle(document.documentElement).fontSize,
  };
})()`;

export type Side = "left" | "right";

/** One tab's directory state as core reports it (see {@link FindDriver.directoryState}). */
export interface DirectoryState {
  tab: number;
  listingKind: string;
  path: string;
  filter: string | null;
  sort: [string, string];
  /** The listing session's identity: a restore keeps it, a recreated listing does not. */
  source: number;
  rows: Array<{ name: string; selected: boolean }>;
  cursorIndex: number | null;
  cursorName: string | null;
  /** Only for the active pane's tab (`Query::TabHistory` names the active tab). */
  history: { back: unknown[]; forward: unknown[] } | null;
}

/** Directories × files of the bulk tree a search can be caught running on. */
export const BULK_DIRS = 120;
export const BULK_FILES_PER_DIR = 120;
/** Bytes of filler in each bulk file, before the one line a content search looks for. */
const BULK_FILLER_BYTES = 16 * 1024;
/** The only line that matches: at the very end of every bulk file, so a content search reads it all. */
export const BULK_NEEDLE = "zzz-bulk-tail-marker";

export interface BulkTree {
  root: string;
  /** Files (and so hits of a content search for {@link BULK_NEEDLE}). */
  files: number;
}

/**
 * A folder tree beside the launch folder (never inside it, so no other spec's
 * counts move) that a content search takes long enough to read for Stop and
 * hide to land while it runs. The expected hit count is the number of files
 * written here.
 */
export async function createBulkTree(fixture: FindFixture): Promise<BulkTree> {
  const root = join(fixture.isolation, "bulk");
  const filler = `${"lorem ipsum dolor sit amet ".repeat(700)}`.slice(0, BULK_FILLER_BYTES);
  const body = `${filler}\n${BULK_NEEDLE}\n`;
  for (let dir = 0; dir < BULK_DIRS; dir += 1) {
    const folder = join(root, `d${String(dir).padStart(3, "0")}`);
    await mkdir(folder, { recursive: true });
    for (let file = 0; file < BULK_FILES_PER_DIR; file += 1) {
      await writeFile(join(folder, `f${String(file).padStart(2, "0")}.txt`), body);
    }
  }
  return { root, files: BULK_DIRS * BULK_FILES_PER_DIR };
}

/**
 * The search root as the dialog's Search in field spells it. Core's logical
 * paths are `/`-separated with a drive segment on Windows; on the Linux
 * harness a native path is already that.
 */
export function logicalPath(nativePath: string): string {
  const slashed = nativePath.split("\\").join("/");
  return `/${slashed.replace(/^([A-Za-z]):/, "$1").replace(/^\/+/, "")}`;
}
