/**
 * The favorites-only picker in the real webview, driven with real key presses:
 * views, folding across a restart, typing an unsaved folder, a pair, a group
 * opened as tabs, and scrolling 200 favorites. Every folder and store is made up.
 */
import { mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PluginClient, TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { nativeClickSelector } from "./helpers/operations.ts";
import { QUICKTHORN_PLAYWRIGHT_SOCKET } from "./helpers/socket.ts";

const SEARCH = '[data-testid="favorites-search"]:not(:disabled)';
const PICKER = '[data-testid="favorites-picker"]';
const SELECTED = '#favorites-results [aria-selected="true"] .favorites-picker__line-name';

let isolation: string, root: string, desktop: RunningDesktop | undefined, page: TauriPage;
let client: PluginClient | undefined;

const segments = (path: string) =>
  `[${path.split("/").filter(Boolean).map(value => `{ kind = "text", value = ${JSON.stringify(value)} }`).join(", ")}]`;
const group = (name: string) => `[[group]]\nid = "g-${name.toLowerCase()}"\nname = "${name}"\n`;

/** Make the folder, with one file that proves which folder a pane lists. */
async function folder(name: string): Promise<string> {
  const path = join(isolation, "places", name);
  await mkdir(path, { recursive: true });
  await writeFile(join(path, `${name}.txt`), "made up\n");
  return path;
}

async function favorite(name: string, groupId?: string): Promise<string> {
  const path = await folder(name);
  return `[[favorite]]\nid = "f-${name}"\nname = "${name}"\n${groupId ? `group_id = "${groupId}"\n` : ""}`
    + `[favorite.target]\nkind = "local"\nsegments = ${segments(path)}\n`;
}

async function launch(): Promise<void> {
  const data = join(isolation, "data");
  await mkdir(data, { recursive: true });
  desktop = await startDesktopWithFixture({ root, isolation, settingsFile: join(isolation, "settings.toml"), entryNames: ["origin.txt"] },
    45_000, { XDG_DATA_HOME: data });
}

/** Connect to the started app. The shared fixture would wait for it before the test can start it. */
async function attach(): Promise<void> {
  client = new PluginClient(QUICKTHORN_PLAYWRIGHT_SOCKET);
  await client.connect();
  page = await new TauriPage(client).waitForWindow(window => window.label === "main", { timeout: 60_000 });
  await page.waitForSelector('[data-testid="pane-left-rows"] .row', 30_000);
}

/** Start with `store` as the favorites file. */
async function start(store: string): Promise<void> {
  await writeFile(join(isolation, "hotlist.toml"), `version = 3\nrevision = 0\n${store}`);
  await launch();
  await attach();
}

async function press(key: string, times = 1, ctrlKey = false): Promise<void> {
  for (let time = 0; time < times; time++) await nativeKeyInput({ key, ctrlKey });
}
async function openPicker(): Promise<void> {
  await press("d", 1, true);
  await page.waitForSelector(SEARCH, 20_000);
}
async function type(text: string): Promise<void> {
  for (const key of text) await press(key);
}

/** What the list shows, top to bottom: folder and pair names, `# Group (n)`, and the divider. */
async function list(): Promise<string[]> {
  return JSON.parse(await page.evaluate<string>(`JSON.stringify([...document.querySelectorAll('#favorites-results .favorites-picker__line')]
    .filter(line => !line.id.startsWith('above-')).map(line => {
      const name = line.querySelector('.favorites-picker__line-name')?.textContent ?? line.textContent;
      const heading = line.matches('.favorites-picker__line--heading');
      return heading ? '# ' + name + ' (' + line.querySelector('.favorites-picker__count').textContent.trim() + ')' : name;
    }))`)) as string[];
}
const view = () => page.evaluate<string>(`document.querySelector('${PICKER} [data-view][aria-pressed="true"]')?.dataset.view ?? ''`);
const selected = () => page.evaluate<string>(`document.querySelector('${SELECTED}')?.textContent ?? ''`);
const poll = <T>(read: () => Promise<T>) => expect.poll(read, { timeout: 20_000 });
const files = (side: "left" | "right") =>
  page.evaluate<string>(`[...document.querySelectorAll('[data-testid="pane-${side}-rows"] .row')].map(row => row.getAttribute('aria-label')).join('|')`);
async function tabs(side: "left" | "right"): Promise<string[]> {
  return JSON.parse(await page.evaluate<string>(`window.__TAURI__.core.invoke('run_query', { query: 'Workspace' })
    .then(result => JSON.stringify(result.Workspace.${side}.tabs.map(tab => tab.path)))`)) as string[];
}
const closed = () => page.waitForFunction(`!document.querySelector('${PICKER}')`, 20_000);

test.beforeEach(async () => {
  isolation = await realpath(await mkdtemp(join(tmpdir(), "quickthorn-favorites-only-")));
  root = join(isolation, "origin");
  await mkdir(root);
  await writeFile(join(root, "origin.txt"), "made up\n");
  await writeFile(join(isolation, "settings.toml"), 'version = 1\n[ui]\ntheme = "light"\nfirst_run_seen = true\n');
});

test.afterEach(async () => {
  client?.disconnect();
  client = undefined;
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
  await rm(isolation, { recursive: true, force: true });
});

test("favorites only, then recent folders, and typing still finds an unsaved folder", async () => {
  test.setTimeout(180_000);
  const unsaved = await folder("filmstrip");
  await start(group("Media") + await favorite("inbox") + await favorite("films", "g-media"));

  // Visit the unsaved folder, then leave it, so it is a recent folder and not an open tab.
  await openPicker();
  await page.getByTestId("favorites-search").fill(unsaved);
  await press("Return");
  await poll(() => files("left")).toContain("filmstrip.txt");
  await closed();
  await openPicker();
  await poll(list).toEqual(["inbox", "# Media (1)", "films"]);
  await poll(selected).toBe("inbox");
  await press("Return");
  await poll(() => files("left")).toContain("inbox.txt");
  await closed();

  await openPicker();
  expect(await view()).toBe("favorites");
  await poll(list).toEqual(["inbox", "# Media (1)", "films"]);
  await press("d", 1, true);
  await poll(view).toBe("recent");
  await poll(list).toContain("filmstrip");
  await press("d", 1, true);
  await poll(view).toBe("open_tabs");
  await press("d", 1, true);
  await poll(view).toBe("favorites");

  await type("film");
  await poll(list).toEqual(["films", "Not in favorites", "filmstrip"]);
  expect(await selected()).toBe("films");
  await press("Down");
  await poll(selected).toBe("filmstrip");
  await press("Return");
  await poll(() => files("left")).toContain("filmstrip.txt");
});

test("a pair opens both panes and a group opens as tabs", async () => {
  test.setTimeout(180_000);
  const [west, east] = [await folder("west"), await folder("east")];
  const pair = `[[favorite]]\nid = "f-both"\nname = "both"\nkind = "pair"\n`
    + `[favorite.left]\nkind = "local"\nsegments = ${segments(west)}\n[favorite.right]\nkind = "local"\nsegments = ${segments(east)}\n`;
  await start(group("Work") + pair + await favorite("alpha", "g-work") + await favorite("beta", "g-work"));

  await openPicker();
  await poll(list).toEqual(["both", "# Work (2)", "alpha", "beta"]);
  await poll(selected).toBe("both");
  await press("Return");
  await poll(() => files("left")).toContain("west.txt");
  await poll(() => files("right")).toContain("east.txt");
  await closed();

  const before = (await tabs("left")).length;
  await openPicker();
  await nativeClickSelector(page, '[data-group="g-work"] .favorites-picker__tabs');
  await poll(async () => (await tabs("left")).length).toBe(before + 2);
  const opened = (await tabs("left")).slice(-2);
  expect(opened[0]).toMatch(/\/alpha$/);
  expect(opened[1]).toMatch(/\/beta$/);
  expect((await tabs("right")).some(path => /\/(alpha|beta)$/.test(path))).toBe(false);
});

test("200 favorites scroll with the keys in a bounded list", async () => {
  test.setTimeout(240_000);
  let store = ["Media", "Work", "Travel", "Home"].map(group).join("");
  const names: string[] = [];
  for (const [index, id] of ["g-media", "g-work", "g-travel", "g-home"].entries()) for (let item = 0; item < 50; item++) {
    const name = `place-${String(index * 50 + item).padStart(3, "0")}`;
    names.push(name);
    store += await favorite(name, id);
  }
  await start(store);
  await openPicker();
  await poll(selected).toBe(names[0]!);

  const inView = () => page.evaluate<boolean>(`(() => {
    const list = document.querySelector('.favorites-picker__results').getBoundingClientRect();
    const row = document.querySelector('#favorites-results [aria-selected="true"]')?.getBoundingClientRect();
    return !!row && row.top >= list.top - 1 && row.bottom <= list.bottom + 1;
  })()`);
  await press("End");
  await poll(selected).toBe(names[199]!);
  await poll(inView).toBe(true);
  await press("Up");
  await poll(selected).toBe(names[198]!);
  await press("Home");
  await poll(selected).toBe(names[0]!);
  await poll(inView).toBe(true);
  await press("Down", 3, true);
  await poll(selected).toBe(names[150]!);
  await poll(inView).toBe(true);
  expect(await page.evaluate<number>("document.querySelectorAll('#favorites-results [role=option]').length")).toBeLessThanOrEqual(201);
  await press("Return");
  await poll(() => files("left")).toContain("place-150.txt");
});

test("a folded group is still folded after a restart", async () => {
  test.setTimeout(240_000);
  await start(group("Media") + group("Work") + await favorite("inbox") + await favorite("films", "g-media") + await favorite("client", "g-work"));
  const saved = await readFile(join(isolation, "hotlist.toml"), "utf8");
  const folded = ["inbox", "# Media (1)", "# Work (1)", "client"];

  await openPicker();
  await poll(selected).toBe("inbox");
  await press("Down");
  await poll(selected).toBe("films");
  await press("Left");
  await poll(list).toEqual(folded);
  expect(await selected()).toBe("Media");
  await poll(() => readFile(join(isolation, "hotlist-view.toml"), "utf8").catch(() => "")).toContain("g-media");
  await press("Escape");
  await closed();
  await stopDesktop(desktop!.process);

  client!.disconnect();
  await launch();
  await attach();
  await openPicker();
  await poll(list).toEqual(folded);
  // Typing looks inside folded groups.
  await type("films");
  // The temporary folder's own name can loosely match too, below it.
  await poll(async () => (await list())[0]).toBe("films");
  expect(await selected()).toBe("films");
  await press("Return");
  await poll(() => files("left")).toContain("films.txt");
  expect(await readFile(join(isolation, "hotlist.toml"), "utf8")).toBe(saved);
});
