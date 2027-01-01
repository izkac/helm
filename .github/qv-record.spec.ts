/**
 * Reading the split Quick View with real key presses: Tab in and out, native
 * scrolling, N / P across preview types, and the pane switch once it closes.
 * Synthetic keys never scroll a webview, so this needs X11 input. Every file
 * is made up.
 */
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PluginClient, TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector } from "./helpers/operations.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET } from "./helpers/socket.ts";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
let isolation: string, desktop: RunningDesktop | undefined, page: TauriPage, client: PluginClient | undefined;

test.beforeAll(async () => {
  isolation = await realpath(await mkdtemp(join(tmpdir(), "quickthorn-reader-")));
  const root = join(isolation, "origin");
  await mkdir(join(root, "0-folder"), { recursive: true });
  const lines = (count: number, text: (n: number) => string) => Array.from({ length: count }, (_, n) => text(n)).join("\n");
  await writeFile(join(root, "a-notes.txt"), lines(500, (n) => `line ${n} ${"wide ".repeat(60)}`));
  await writeFile(join(root, "b-guide.md"), lines(200, (n) => `## Part ${n}\n\nMade up text.\n`));
  await writeFile(join(root, "c-table.csv"), lines(150, (n) => Array.from({ length: 12 }, (_, c) => `r${n}c${c}`).join(",")));
  await writeFile(join(root, "d-dot.png"), Buffer.from(PNG, "base64"));
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\nfirst_run_seen = true\n');
  desktop = await startDesktopWithFixture({ root, isolation, settingsFile, entryNames: ["a-notes.txt"] }, 45_000);
  client = new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);
  await client.connect();
  page = await new TauriPage(client).waitForWindow((window) => window.label === "main", { timeout: 60_000 });
  await page.waitForSelector('[data-testid="pane-left-rows"] .row', 30_000);
  console.log("RECORDER", await page.evaluate<string>(`(() => {
    const ev = window.__ev = []; const put = (t) => { ev.push(Math.round(performance.now()) + ' ' + t); if (ev.length > 260) ev.shift(); };
    const tag = (t) => t?.closest?.('.row')?.getAttribute('aria-label') ?? t?.dataset?.testid ?? (typeof t?.className === 'string' ? t.className : undefined) ?? String(t?.nodeName);
    for (const type of ['pointerdown','mousedown','mouseup','click','dblclick','keydown','focusin','focusout','blur','focus','pointercancel','dragstart','selectstart'])
      window.addEventListener(type, (e) => put(type + ':' + tag(e.target) + (e.key ? ' ' + e.key : '') + (e.clientX != null ? ' ' + e.clientX + ',' + e.clientY + ' b' + e.button : '')), true);
    window.addEventListener('mousemove', (e) => { const last = ev[ev.length - 1] ?? ''; const t = 'move ' + e.clientX + ',' + e.clientY + ' ' + tag(e.target); if (!last.endsWith(t)) put(t); }, true);
    window.addEventListener('resize', () => put('resize ' + innerWidth + 'x' + innerHeight), true);
    const old = window.fetch; window.fetch = function (u, o) { const url = String(u?.url ?? u); if (!url.includes('ipc')) return old.apply(this, arguments);
      const c = url.split('/').pop(); const b = o?.body; const text = typeof b === 'string' ? b : b ? new TextDecoder().decode(b) : ''; const skip = /playwright/i.test(c);
      if (!skip) put('> ' + c + ' ' + text.slice(0, 200)); const r = old.apply(this, arguments);
      if (!skip) r.then((v) => v.clone().text().then((t) => put('< ' + c + ' ' + v.status + ' ' + (v.headers.get('Tauri-Response') ?? '') + ' ' + t.slice(0, 110))), (e) => put('ERR ' + c + ' ' + e)); return r; };
    const wrapped = window.fetch !== old;
    return wrapped; })()`));
});

test.afterEach(async ({}, info) => {
  if (info.status === "passed") return;
  console.log("ORIGIN " + await read("performance.timeOrigin"));
  console.log("EVENTS\n" + await read("window.__ev.join('\\n')"));
  console.log("STATUS " + await read("[...document.querySelectorAll('[role=status],[role=alert],footer')].map((e) => e.textContent).join(' # ')"));
  console.log("ROW " + await read(`JSON.stringify(document.querySelector('[data-testid="pane-left-rows"] .row[aria-label="0-folder"]')?.getBoundingClientRect())`));
});

test.afterAll(async () => {
  client?.disconnect();
  if (desktop) await stopDesktop(desktop.process);
  if (isolation) await rm(isolation, { recursive: true, force: true });
});

const press = (key: string, ctrlKey = false) => nativeKeyInput({ key, ctrlKey });
const poll = <T>(read: () => Promise<T>) => expect.poll(read, { timeout: 10_000 });
const read = (script: string) => page.evaluate<string>(`String(${script})`);
const focus = () => read("document.activeElement?.dataset.testid");
const cursor = () => read(`document.querySelector('.pane[data-active="true"] .row--cursor')?.getAttribute('aria-label')`);
const shown = () => read(`document.querySelector('[data-testid="quick-view-path"]')?.textContent`);
const active = () => read(`document.querySelector('.pane[data-active="true"]')?.dataset.side`);
/** The panes carrying the brass top edge: one at a time, where the keys go. */
const edged = () => read(`[...document.querySelectorAll('.pane')].filter((pane) => getComputedStyle(pane.querySelector('.tabstrip')).boxShadow !== 'none').map((pane) => pane.dataset.side)`);
const scroll = async (axis: "Top" | "Left") => Number(await read(`document.activeElement.scroll${axis}`));

test("reads, skims and leaves the split preview from the keyboard", async () => {
  test.setTimeout(120_000);
  await nativeClickSelector(page, '[data-testid="pane-left-rows"] .row[aria-label="a-notes.txt"]');
  await poll(cursor).toBe("a-notes.txt");
  await press("q", true);
  await poll(shown).toBe("a-notes.txt");
  await page.waitForSelector('[data-testid="quick-view-line-0"]', 10_000);
  await poll(() => read(`document.querySelector('[data-testid="quick-view-keys"]').textContent`)).toBe("Tab Read");

  expect(await edged()).toBe("left");

  await press("Tab");
  await poll(focus).toBe("quick-view-scroller");
  expect(await active()).toBe("left");
  await poll(edged).toBe("right");
  await press("Next");
  await poll(() => scroll("Top")).toBeGreaterThan(100);
  await press("Right");
  await poll(() => scroll("Left")).toBeGreaterThan(0);
  expect(await cursor()).toBe("a-notes.txt");

  // Full window and back: still reading, at the same place.
  const top = await scroll("Top");
  for (const leave of [() => nativeKeyInput({ key: "Return", altKey: true }), () => press("Escape")]) {
    await nativeKeyInput({ key: "Return", altKey: true });
    await poll(() => read(`document.querySelector('.quick-view-window').open`)).toBe("true");
    await leave();
    await poll(() => read(`document.querySelector('.quick-view-window').open`)).toBe("false");
    await poll(focus).toBe("quick-view-scroller");
    expect(await edged()).toBe("right");
    expect(await scroll("Top")).toBe(top);
  }

  // The icon does the same with the mouse, from the preview and from the list.
  for (const from of ["quick-view-scroller", "pane-left-rows"]) {
    if (from === "pane-left-rows") await press("Escape");
    await poll(focus).toBe(from);
    await nativeClickSelector(page, '[data-testid="quick-view-expand"]');
    await poll(() => read(`document.querySelector('.quick-view-window').open`)).toBe("true");
    await press("Escape");
    await poll(() => read(`document.querySelector('.quick-view-window').open`)).toBe("false");
    await poll(focus).toBe(from);
  }
  await press("Tab");
  await poll(focus).toBe("quick-view-scroller");

  // The next file replaces the focused element; the reader stays in the preview, at its top.
  await press("n");
  await poll(shown).toBe("b-guide.md");
  await page.waitForSelector('[data-testid="quick-view-markdown"]', 10_000);
  await poll(focus).toBe("quick-view-scroller");
  expect(await cursor()).toBe("b-guide.md");
  expect(await scroll("Top")).toBe(0);
  await press("Next");
  await poll(() => scroll("Top")).toBeGreaterThan(100);

  await press("n");
  await page.waitForSelector('[data-testid="quick-view-table"]', 10_000);
  await poll(focus).toBe("quick-view-scroller");
  const firstRow = () => read(`document.querySelector('[data-testid="quick-view-table"] tbody th')?.textContent`);
  expect(await firstRow()).toBe("1");
  await press("End");
  await poll(() => scroll("Top")).toBeGreaterThan(100);
  await expect.poll(async () => { await press("Next"); return firstRow(); }, { timeout: 10_000 }).toBe("65");

  await press("n");
  await poll(focus).toBe("quick-view-image-frame");
  await press("Next");
  await press("Down");
  expect(await cursor()).toBe("d-dot.png");
  await press("p");
  await poll(shown).toBe("c-table.csv");
  await poll(focus).toBe("quick-view-scroller");

  await press("Escape");
  await poll(focus).toBe("pane-left-rows");
  await poll(edged).toBe("left");
  await press("Down");
  await poll(cursor).toBe("d-dot.png");
  await press("Tab");
  await poll(focus).toBe("quick-view-image-frame");
  await press("Tab");
  await poll(focus).toBe("pane-left-rows");
  expect(await active()).toBe("left");

  // A folder summary has nothing to scroll, but its keys still never reach the list.
  await nativeClickSelector(page, '[data-testid="pane-left-rows"] .row[aria-label="0-folder"]');
  await poll(cursor).toBe("0-folder");
  await poll(shown).toBe("0-folder");
  await page.waitForSelector('[data-testid="quick-view-folder-summary"]', 30_000);
  await press("Tab");
  await poll(focus).toBe("quick-view");
  await press("Down");
  expect(await cursor()).toBe("0-folder");

  // Closing Quick View hands the keyboard back, and Tab switches panes again.
  await press("q", true);
  await poll(() => read(`document.querySelector('[data-testid="quick-view"]')`)).toBe("null");
  await poll(focus).toBe("pane-left-rows");

  // The same from full window, where the preview had the keyboard.
  await press("q", true);
  await page.waitForSelector('[data-testid="quick-view-folder-summary"]', 10_000);
  await press("Tab");
  await poll(focus).toBe("quick-view");
  await nativeKeyInput({ key: "Return", altKey: true });
  await poll(() => read(`document.querySelector('.quick-view-window').open`)).toBe("true");
  await press("q", true);
  await poll(() => read(`document.querySelector('[data-testid="quick-view"]')`)).toBe("null");
  await poll(focus).toBe("pane-left-rows");

  await press("Tab");
  await poll(active).toBe("right");
});
// Temporary recorder, see click-record.yml.
// Second recording: after the files that ran before it.
// Third recording: with a log of the windows.
