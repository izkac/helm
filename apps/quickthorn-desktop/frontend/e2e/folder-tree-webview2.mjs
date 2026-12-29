// Windows, from the checkout: node apps/quickthorn-desktop/frontend/e2e/folder-tree-webview2.mjs <debug-exe>
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, mkdtemp, realpath, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { pathToFileURL } from "node:url";

const sides = ["left", "right"];
const marks = ["00-mark.txt", "01-mark.txt"];
const rows = side => `[data-testid="pane-${side}-rows"]`;
const shared = ".folder-tree-slot [role=tree]";
const temporary = ".folder-tree--temporary [role=tree]";
const inPane = '[data-testid="pane-left"] .folder-tree--in-pane [role=tree]';
const cycle = "Control+Shift+F8";
const toggle = "Control+F8";

export async function folderTreeFixture() {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-folder-tree-"));
  const root = await realpath(isolation).then(dir => join(dir, "listing"));
  for (const dir of ["a/b/c", "a/x", "sibling"]) {
    await mkdir(join(root, dir), { recursive: true });
  }
  const entryNames = ["a", "sibling", ...marks];
  for (const dir of ["", "a/b", "sibling"]) {
    for (const name of marks) await writeFile(join(root, dir, name), name);
  }
  for (let index = 2; index < 40; index++) {
    const name = `${String(index).padStart(2, "0")}-file.txt`;
    await writeFile(join(root, "a/b", name), name);
  }
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\nfirst_run_seen = true\ntheme = "light"\nfolder_tree = "off"\n');
  return { isolation, root, entryNames, settingsFile };
}

async function eventually(check, timeout = 10_000) {
  const deadline = Date.now() + timeout;
  for (;;) {
    try {
      return await check();
    } catch (error) {
      if (Date.now() >= deadline) throw error;
      await delay(100);
    }
  }
}

// The Linux spec shares the journey. Only the transport and reporting differ.
export async function driveFolderTree(fixture, { evaluate, press, step, screenshot }) {
  const root = fixture.root.replace(/^([A-Za-z]):/, "/$1").replaceAll("\\", "/");
  const inside = path => typeof path === "string" && (path === root || path.startsWith(`${root}/`));
  const a = `${root}/a`;
  const b = `${a}/b`;
  const sibling = `${root}/sibling`;
  const read = async expression => JSON.parse(await evaluate(`JSON.stringify(${expression})`));
  const ask = async query => JSON.parse(await evaluate(
    `window.__TAURI__.core.invoke("run_query", {query: ${JSON.stringify(query)}}).then(JSON.stringify)`,
  ));
  const workspace = async () => (await ask("Workspace")).Workspace;
  const listing = async tab => (await ask({ ListWindow: { tab, offset: 0, len: 64 } })).Window;
  const treeWindow = async (view, offset, len) => (await ask({ FolderTree: { view, offset, len } })).FolderTree;
  async function tree(view) {
    // The followed folder can be hundreds of rows below the volume root.
    const { cursor_index: cursor } = await treeWindow(view, 0, 1);
    return treeWindow(view, Math.max((cursor ?? 0) - 8, 0), 32);
  }
  const domTree = selector => read(`Array.from(document.querySelectorAll(${JSON.stringify(selector)}), tree => ({
    focused: tree.contains(document.activeElement),
    current: tree.querySelector('[aria-current=location] .folder-tree__name')?.textContent,
    rows: Array.from(tree.querySelectorAll('[role=treeitem]'), row => ({
      name: row.querySelector('.folder-tree__name').textContent,
      expanded: row.getAttribute('aria-expanded'),
      selected: row.getAttribute('aria-selected'),
      focused: row === document.activeElement,
      visible: row.getBoundingClientRect().bottom > tree.getBoundingClientRect().top
        && row.getBoundingClientRect().top < tree.getBoundingClientRect().bottom,
    })),
  }))`);
  const domPane = side => read(`(() => {
    const pane = document.querySelector('[data-testid="pane-${side}"]');
    const list = pane?.querySelector(${JSON.stringify(rows(side))});
    return {
      path: Array.from(pane?.querySelectorAll('[data-testid^="pane-${side}-breadcrumb-"][data-target]') ?? [])
        .at(-1)?.getAttribute('data-target'),
      tabs: Array.from(pane?.querySelectorAll('[data-tab-id]') ?? [], tab => Number(tab.dataset.tabId)),
      activeTab: Number(pane?.querySelector('[data-tab-id][aria-current=page]')?.dataset.tabId),
      active: pane?.dataset.active === 'true',
      focused: list?.contains(document.activeElement) ?? false,
      visible: !!list && getComputedStyle(list).visibility === 'visible',
      cursor: list?.querySelector('.row--cursor')?.getAttribute('aria-label'),
      selected: Array.from(list?.querySelectorAll('.row[aria-selected=true]') ?? [], row => row.getAttribute('aria-label')).sort(),
      visibleRows: Array.from(list?.querySelectorAll('.row') ?? [], row => row.getAttribute('aria-label')),
    };
  })()`);
  const currentTab = (ws, side) => ws[side].tabs.find(tab => tab.tab === ws[side].active_tab);

  async function expectPaths(left, right) {
    await eventually(async () => {
      const ws = await workspace();
      for (const [side, expected] of [["left", left], ["right", right]]) {
        assert.equal(currentTab(ws, side).path, expected, `core ${side} path`);
        assert.equal((await domPane(side)).path, expected, `breadcrumb ${side} path`);
      }
    });
  }

  async function expectActive(side, files = true) {
    await eventually(async () => {
      assert.equal((await workspace()).active_side, side, "core active pane");
      const dom = await domPane(side);
      assert(dom.active, `DOM active pane should be ${side}`);
      if (files) assert(dom.focused, `${side} file list should own focus`);
    });
  }

  async function key(chord, target) {
    const ws = await workspace();
    for (const side of sides) {
      const path = currentTab(ws, side).path;
      assert(inside(path), `Refusing ${chord}: core ${side} path is outside the fixture`);
      assert.equal((await domPane(side)).path, path, `Refusing ${chord}: ${side} breadcrumb disagrees`);
    }
    assert([cycle, toggle, "Alt+F10", "Tab", "ArrowDown", "ArrowRight", "Home", "Insert",
      "Enter", "Shift+Enter"].includes(chord), `Unexpected test key ${chord}`);
    if (chord.endsWith("Enter")) {
      assert(inside(target?.path), "Refusing Enter without a fixture destination");
      if (target.view) {
        assert.equal((await tree(target.view)).rows.find(row => row.has_cursor)?.path, target.path);
        const [view] = await domTree(target.selector);
        assert(view?.rows.some(row => row.focused && row.selected === "true"
          && row.name === target.path.split("/").at(-1)), "Refusing Enter without a focused tree target");
      } else {
        const side = ws.active_side;
        const dom = await domPane(side);
        const result = await listing(ws[side].active_tab);
        const row = result.rows[result.cursor_index];
        assert(row?.is_dir && !row.is_parent && `${dom.path}/${row.name}` === target.path);
        assert(dom.focused && dom.cursor === row.name, "Refusing Enter without a focused folder row");
      }
    }
    await press(chord);
  }

  async function fileState(side, ws) {
    const result = await listing(ws[side].active_tab);
    assert(result.complete && !result.listing_error);
    return {
      activeTab: ws[side].active_tab,
      tabs: ws[side].tabs.map(tab => ({ id: tab.tab, path: tab.path })),
      cursor: result.rows[result.cursor_index]?.name,
      selected: result.rows.filter(row => row.selected).map(row => row.name).sort(),
      listing: result.rows.map(row => row.name),
      source: result.source_id,
      generation: result.generation,
    };
  }

  async function expectFileState(side, expected) {
    return eventually(async () => {
      const state = await fileState(side, await workspace());
      assert.deepEqual(state, expected, `core ${side} file state`);
      const dom = await domPane(side);
      assert.deepEqual(dom.tabs, expected.tabs.map(tab => tab.id), `${side} rendered tabs`);
      assert.equal(dom.activeTab, expected.activeTab, `${side} rendered active tab`);
      assert.equal(dom.path, expected.tabs.find(tab => tab.id === expected.activeTab).path);
      assert(dom.visible, `${side} file list should be visible`);
      assert.equal(dom.cursor, expected.cursor, `${side} rendered cursor`);
      assert.deepEqual(dom.selected, expected.selected, `${side} rendered selection`);
      return dom;
    });
  }

  async function fileCursor(side, name, chord) {
    await key(chord);
    await eventually(async () => {
      assert.equal((await fileState(side, await workspace())).cursor, name);
      assert.equal((await domPane(side)).cursor, name);
    });
  }

  async function markFiles(side) {
    const { listing: names } = await fileState(side, await workspace());
    const first = names.indexOf(marks[0]);
    assert(first > 0 && names[first + 1] === marks[1], "fixture mark rows should be adjacent");
    await fileCursor(side, names[0], "Home");
    for (const name of names.slice(1, first + 1)) await fileCursor(side, name, "ArrowDown");
    for (const [index, name] of marks.entries()) {
      await key("Insert");
      await eventually(async () => {
        assert.deepEqual((await fileState(side, await workspace())).selected, marks.slice(0, index + 1));
        assert.equal((await domPane(side)).selected.includes(name), true);
      });
    }
    const state = await fileState(side, await workspace());
    assert(state.cursor && state.cursor !== "..", "fixture needs a non-parent cursor");
    await expectFileState(side, state);
    return state;
  }

  async function layout(expected, columns) {
    await eventually(async () => {
      assert.equal((await ask("Settings")).Settings.ui.folder_tree ?? "off", expected);
      assert.equal((await domTree(shared)).length, columns, "rendered tree columns");
    });
  }

  async function expectTreeCursor(view, selector, target, side = "left") {
    return eventually(async () => {
      const result = await tree(view);
      assert(result.focused, "core tree should own focus");
      assert.equal(result.followed_pane, side);
      assert.equal(result.rows.find(row => row.has_cursor)?.path, target);
      const [dom] = await domTree(selector);
      assert(dom?.focused && dom.rows.some(row => row.visible && row.focused
        && row.selected === "true" && row.name === target.split("/").at(-1)),
      `target ${target} should be revealed with DOM focus`);
      return result;
    });
  }

  async function firstChild(view, selector, parent, child) {
    const result = await expectTreeCursor(view, selector, parent);
    if (!result.rows.find(row => row.has_cursor).is_expanded) await key("ArrowRight");
    await eventually(async () => {
      const { rows } = await tree(view);
      assert.equal(rows[rows.findIndex(row => row.has_cursor) + 1]?.path, child,
        "first child should be the next tree row");
    });
    await key("ArrowDown");
    return expectTreeCursor(view, selector, child);
  }

  let baseline;
  await step("Fixture opens in both panes with distinct paths and marked rows", async () => {
    await expectPaths(root, root);
    await eventually(async () => assert.equal(await read("document.documentElement.dataset.theme"), "light"));
    await layout("off", 0);
    await evaluate(`document.querySelector(${JSON.stringify(rows("left"))}).focus()`);
    await expectActive("left");
    await key("Tab");
    await expectActive("right");
    await fileCursor("right", "..", "Home");
    await fileCursor("right", "a", "ArrowDown");
    await fileCursor("right", "sibling", "ArrowDown");
    await key("Enter", { path: sibling });
    await expectPaths(root, sibling);
    const right = await markFiles("right");
    await key("Tab");
    await expectActive("left");
    baseline = { left: await markFiles("left"), right };
    return { left: root, right: sibling, marks };
  });

  await step("Ctrl+Shift+F8 cycles Off → Shared → Per pane → Off and preserves file state", async () => {
    for (const [expected, count] of [["shared", 1], ["per_pane", 2], ["off", 0]]) {
      await key(cycle);
      await layout(expected, count);
      for (const side of sides) await expectFileState(side, baseline[side]);
    }
    return { columns: [0, 1, 2, 0], baseline };
  });

  await step("Shared tree follows the active pane and reveals its folder", async () => {
    await key(cycle);
    await layout("shared", 1);
    for (const [side, target] of [["left", root], ["right", sibling], ["left", root]]) {
      if ((await workspace()).active_side !== side) await key("Tab");
      await expectActive(side);
      await eventually(async () => {
        const result = await tree("shared");
        assert.equal(result.followed_pane, side);
        assert.equal(result.followed_tab, baseline[side].activeTab);
        assert.equal(result.rows.find(row => row.is_followed)?.path, target,
          `core followed folder (${result.total} rows, cursor ${result.cursor_index})`);
        assert.equal((await domTree(shared))[0]?.current, target.split("/").at(-1));
      });
    }
    return { followed: [root, sibling, root] };
  });

  await step("Right expands collapsed a and exposes b and x", async () => {
    await key("Alt+F10");
    const before = await firstChild("shared", shared, root, a);
    assert.equal(before.rows.find(row => row.path === a).is_expanded, false);
    assert.equal((await domTree(shared))[0].rows.find(row => row.focused).expanded, "false");
    assert(!before.rows.some(row => row.path === b));
    await key("ArrowRight");
    await eventually(async () => {
      const result = await expectTreeCursor("shared", shared, a);
      assert(result.rows.find(row => row.path === a).is_expanded);
      assert(result.rows.some(row => row.path === b));
      assert(result.rows.some(row => row.path === `${a}/x`));
      const [dom] = await domTree(shared);
      assert.equal(dom.rows.find(row => row.focused).expanded, "true");
      for (const name of ["b", "x"]) assert(dom.rows.some(row => row.name === name));
    });
    await screenshot?.("shared-daylight");
    return { expanded: a, children: ["b", "x"], ariaExpanded: true };
  });

  await step("Enter opens a in the followed pane", async () => {
    await key("Enter", { path: a, view: "shared", selector: shared });
    await expectPaths(a, sibling);
    return { left: a, right: sibling };
  });

  await step("Shift+Enter opens b in the other pane", async () => {
    await firstChild("shared", shared, a, b);
    await key("Shift+Enter", { path: b, view: "shared", selector: shared });
    await expectPaths(a, b);
    return { left: a, right: b };
  });

  await step("Alt+F10 opens the temporary tree with the layout off", async () => {
    await key(cycle);
    await layout("per_pane", 2);
    await key(cycle);
    await layout("off", 0);
    await key("Alt+F10");
    await expectTreeCursor("shared", temporary, a);
    return { focused: "temporary", cursor: a };
  });

  await step("Enter opens b, closes the temporary tree and returns focus to the left list", async () => {
    await firstChild("shared", temporary, a, b);
    await key("Enter", { path: b, view: "shared", selector: temporary });
    await expectPaths(b, b);
    await layout("off", 0);
    await expectActive("left");
    return { left: b, right: b, focused: "left file list" };
  });

  let saved;
  let visibleRows;
  let tabView;
  await step("Ctrl+F8 shows and focuses the in-pane tree with the Enter target", async () => {
    saved = await markFiles("left");
    visibleRows = (await domPane("left")).visibleRows;
    tabView = { tab: saved.activeTab };
    await key(toggle);
    await expectTreeCursor(tabView, inPane, b);
    assert.match(await read("document.querySelector('.folder-tree--in-pane .folder-tree__heading').textContent"),
      /Folder tree\s*Enter\s+Open in right pane/);
    assert.equal((await domPane("left")).visible, false, "the tree should cover the file list");
    assert.deepEqual(await fileState("left", await workspace()), saved);
    await screenshot?.("in-pane");
    return { focused: "left in-pane tree", indicator: "Folder tree", enterTarget: "right pane" };
  });

  await step("Tab activates the right pane and returning left refocuses its tree", async () => {
    await key("Tab");
    await expectActive("right");
    await eventually(async () => assert.equal((await tree(tabView)).focused, false));
    await key("Tab");
    await expectActive("left", false);
    await expectTreeCursor(tabView, inPane, b);
    return { focused: ["right file list", "left in-pane tree"] };
  });

  await step("Ctrl+F8 restores the same listing session, cursor and selection", async () => {
    await key(toggle);
    await expectActive("left");
    assert.equal((await domTree(inPane)).length, 0);
    const dom = await expectFileState("left", saved);
    assert.deepEqual(dom.visibleRows, visibleRows);
    return { cursor: saved.cursor, selected: saved.selected, listingSession: saved.source };
  });
}

async function windowsJourney(binary) {
  assert.equal(process.platform, "win32", "This driver requires Windows WebView2");
  assert(binary, "Pass the freshly built debug quickthorn-desktop.exe as the first argument");
  const { chromium } = await import("playwright-core");
  const fixture = await folderTreeFixture();
  const { isolation } = fixture;
  const server = createServer().listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  server.close();
  await once(server, "close");

  const localAppData = join(isolation, "local-app-data");
  const appData = join(isolation, "app-data");
  await mkdir(localAppData);
  await mkdir(appData);
  const childEnv = Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(QUICKTHORN_|WEBVIEW2_|APPDATA$|LOCALAPPDATA$)/i.test(name)));
  const child = spawn(await realpath(binary), [fixture.root], {
    env: {
      ...childEnv,
      LOCALAPPDATA: localAppData,
      APPDATA: appData,
      WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      QUICKTHORN_SETTINGS_FILE: fixture.settingsFile,
      QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
      QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
      QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
      QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
      QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
      QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
      QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
      QUICKTHORN_FAKE_CREDENTIALS: "1",
    },
    stdio: "ignore",
  });
  const exited = new Promise(done => {
    child.once("exit", done);
    child.once("error", done);
  });
  const url = `http://127.0.0.1:${port}`;
  let browser;
  let page;
  let current = "Windows WebView2 launch";
  console.log(`Scratch evidence: ${isolation}`);
  console.log(`Isolated Quickthorn PID ${child.pid}, CDP port ${port}`);
  try {
    browser = await eventually(async () => {
      assert(child.pid && child.exitCode === null, "Isolated Quickthorn process exited before WebView2 attached");
      return chromium.connectOverCDP(url, { timeout: 1_000 });
    }, 30_000);
    page = await eventually(() => {
      const target = browser.contexts().flatMap(context => context.pages()).find(page => /^(http:\/\/tauri\.localhost|tauri:\/\/localhost)/.test(page.url()));
      assert(target, "Waiting for the bundled Tauri page");
      return target;
    });
    await driveFolderTree(fixture, {
      evaluate: source => page.evaluate(source),
      press: key => page.keyboard.press(key),
      step: async (name, check) => {
        current = name;
        console.log(`PASS ${name} ${JSON.stringify(await check())}`);
      },
      screenshot: async name => {
        const path = join(isolation, `${name}.png`);
        await page.screenshot({ path, timeout: 10_000 });
        console.log(`Screenshot: ${path}`);
      },
    });
  } catch (error) {
    console.error(`FAIL ${current}`);
    throw error;
  } finally {
    if (child.pid && child.exitCode === null) child.kill();
    await exited;
    await browser?.close().catch(() => undefined);
    await eventually(async () => {
      const listening = await fetch(`${url}/json/version`, { signal: AbortSignal.timeout(500) })
        .then(() => true, () => false);
      assert.equal(listening, false, "Isolated WebView2 debug port should close");
    });
    console.log(`Isolated Quickthorn PID ${child.pid} exited and CDP port ${port} closed`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  await windowsJourney(process.argv[2]);
}
