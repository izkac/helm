/** Run with QUICKTHORN_TUI_BIN, QUICKTHORN_CLI_BIN, QUICKTHORN_NODE_PTY_MODULE and QUICKTHORN_XTERM_HEADLESS_MODULE. */
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { basename, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { binaryFrom, exists, keepDays, keepUntil, managedFixture } from "../../../scripts/e2e/managed-folders-fixture.mjs";

const require = createRequire(import.meta.url);
const cols = 170;
const rows = 36;
const keys = { palette: "\x10", enter: "\r", escape: "\x1b", left: "\x1b[D", up: "\x1b[A", down: "\x1b[B", clear: "\x01", backspace: "\x7f" };

async function main() {
  assert.equal(process.platform, "win32", "This journey requires Windows ConPTY");
  const pty = require(process.env.QUICKTHORN_NODE_PTY_MODULE ? resolve(process.env.QUICKTHORN_NODE_PTY_MODULE) : "node-pty");
  const { Terminal } = require(process.env.QUICKTHORN_XTERM_HEADLESS_MODULE ? resolve(process.env.QUICKTHORN_XTERM_HEADLESS_MODULE) : "@xterm/headless");
  const binary = await binaryFrom("QUICKTHORN_TUI_BIN");
  const fixture = await managedFixture(await binaryFrom("QUICKTHORN_CLI_BIN"));
  let term, screen, data, status, exit;
  let painted = Promise.resolve();
  let phase = "launch";
  try {
    screen = new Terminal({ cols, rows, allowProposedApi: true });
    term = pty.spawn(binary, [fixture.start], { cols, rows, cwd: fixture.start, env: fixture.env, useConpty: true });
    data = term.onData(chunk => { painted = new Promise(done => screen.write(chunk, done)); });
    status = term.onExit(event => { exit = event; });

    const send = key => term.write(key);
    const selected = (text, label) => text.split("\n").some(line => line.trimStart().startsWith("> ") && line.includes(label));
    function paneHas(text, side, marker) {
      const start = side === "left" ? 0 : cols / 2;
      const end = start + cols / 2;
      return text.split("\n").some(line => line.slice(start, end).includes(marker));
    }
    function frame() {
      const buffer = screen.buffer.active;
      return Array.from({ length: rows }, (_, y) => buffer.getLine(buffer.viewportY + y)?.translateToString(true) ?? "").join("\n");
    }
    async function waitFor(label, predicate) {
      const deadline = Date.now() + 20_000;
      while (Date.now() < deadline) {
        await painted;
        const text = frame();
        if (typeof predicate === "string" ? text.includes(predicate) : predicate(text)) return text;
        if (exit) throw new Error(`${label}: Quickthorn exited ${JSON.stringify(exit)}\n${text}`);
        await delay(35);
      }
      throw new Error(`${label}: timed out\n${frame()}`);
    }
    async function command(id, title) {
      send(keys.palette);
      await waitFor("command palette", text => text.includes("Search:") && text.includes("[Enter] Run"));
      send(id);
      await waitFor(`highlight ${id}`, `Focus: ${id} `);
      send(keys.enter);
      await waitFor(`open ${title}`, text => text.includes(title) && !text.includes("[Enter] Run"));
    }
    async function select(label, downwardSteps) {
      for (let step = 0; step < downwardSteps; step++) {
        await painted;
        if (selected(frame(), label)) return;
        const previous = frame();
        send(keys.down);
        await waitFor(`advance toward ${label}`, text => text !== previous);
      }
      await waitFor(`select ${label}`, text => selected(text, label));
    }

    await waitFor("initial panes", text => paneHas(text, "left", fixture.startMarker) &&
      paneHas(text, "right", fixture.startMarker) && text.includes("Ctrl+P"));
    phase = "first-location wizard";
    await fixture.noConfigYet();
    await command("ui.settings_open", "Settings [Appearance]");
    send(keys.left);
    await waitFor("Managed Folders settings", "Settings [Managed Folders]");
    await select("Add a managed location", 1);
    send(keys.enter);
    await waitFor("folder input", "> Folder");
    send(fixture.root);
    await waitFor("typed location", fixture.root);
    send(keys.enter);
    await waitFor("default Temporary type", "> Temporary");
    send(keys.enter);
    await waitFor("location-specific keep period", "Keep for · this location");
    send(keys.clear);
    send(String(keepDays));
    await waitFor("edited keep period", `> ${keepDays} days`);
    send(keys.enter);
    const preview = await waitFor("ready read-only report", text => text.includes("Enter Save location") &&
      text.includes(fixture.move.name) && text.includes(fixture.keep.name));
    const date = keepUntil.toISOString().slice(0, 10);
    assert.equal(preview.split(`Keep until ${date}`).length - 1, 2);
    await fixture.noConfigYet();
    await fixture.originalFiles();
    send(keys.enter);
    await waitFor("saved location", "Location saved");
    await fixture.savedReport();
    await fixture.originalFiles();
    const config = await fixture.configBytes();

    phase = "settings search and overlap";
    send("keep");
    const retention = `Keep for (${basename(fixture.root)})`;
    await waitFor("retention search result", text => text.includes("Search: keep") && text.includes(retention));
    await select(retention, 20);
    assert.match(frame().split("\n").find(line => line.includes(`> ${retention}`)), new RegExp(`\\b${keepDays}\\b`));
    // Return to the search field before clearing it.
    send(keys.up.repeat(20));
    send(keys.backspace.repeat("keep".length));
    await waitFor("clear settings search", text => !text.includes("Search: keep") && text.includes("Add a managed location"));
    await select("Add a managed location", 1);
    send(keys.enter);
    await waitFor("overlap folder input", "> Folder");
    send(fixture.move.path);
    await waitFor("overlap fix", text => /overlap/i.test(text) && /choose a folder outside the other managed location/i.test(text.replaceAll("\n", " ")));
    send(keys.enter);
    await waitFor("overlap keeps the wizard at the folder step", text => text.includes("> Folder") && /overlap/i.test(text));
    assert.deepEqual(await fixture.configBytes(), config);
    await fixture.originalFiles();
    send(keys.escape);
    await waitFor("leave overlap wizard", text => text.includes("Esc Close") && !text.includes("> Folder"));
    send(keys.escape);
    await waitFor("back to panes", fixture.startMarker);

    phase = "open a folder and pin the other";
    await command("managed.view", "Managed Folders");
    await waitFor("reclaimable window", text => text.includes("[Reclaimable 2]") && text.includes(fixture.move.name));
    await select(fixture.move.name, 2);
    await waitFor("keep date matches the preview", `Keep until ${date}`);
    send(keys.enter);
    await waitFor("Enter opens the folder in the original left pane", text =>
      paneHas(text, "left", fixture.move.marker) && paneHas(text, "right", fixture.startMarker));
    send(keys.backspace);
    await waitFor("leave the open target before planning cleanup", text =>
      paneHas(text, "left", fixture.move.name) && paneHas(text, "left", fixture.keep.name) &&
      paneHas(text, "right", fixture.startMarker) && !paneHas(text, "left", fixture.move.marker));
    await command("managed.view", "Managed Folders");
    await waitFor("report rows after navigation", fixture.keep.name);
    await select(fixture.keep.name, 2);
    send("k");
    await waitFor("pin updates the reclaimable window", "[Reclaimable 1]");
    await fixture.assertPinned();

    phase = "confirm a real cleanup plan";
    send("p");
    await waitFor("reviewed plan totals", text => /1 to set aside \([^)]+\).*1 to keep.*0 report only/.test(text) && text.includes("y Confirm Set Aside"));
    await select(fixture.keep.name, 2);
    await waitFor("plan explains the pin", "Pinned in user settings");
    send(keys.enter);
    await waitFor("Enter leaves the review open", "y Confirm Set Aside");
    await fixture.originalFiles();
    assert.equal(await fixture.quarantineReceipt(), undefined);
    send("y");
    await waitFor("completed quarantine", "Set aside 1 ·");
    const quarantined = await fixture.quarantineReceipt();
    assert(quarantined);

    phase = "undo from Jobs history";
    send("o");
    await waitFor("Jobs history shows the completed quarantine move and its undo", text =>
      text.includes("Jobs: History | Active 0 | History 1 ") &&
      /^│> #job \d+ multi-rename \[DONE\]/m.test(text) &&
      text.includes(`${fixture.move.bytes}/${fixture.move.bytes} bytes processed`) && text.includes("u Undo latest"));
    send("u");
    const deadline = Date.now() + 15_000;
    for (;;) {
      try { await fixture.originalFiles(); break; } catch (error) {
        if (Date.now() >= deadline) throw error;
        await delay(35);
      }
    }
    assert.equal(await exists(quarantined), false);
    await fixture.assertPinned();
    send(keys.escape);
    await waitFor("return to panes", fixture.startMarker);
    send("q");
    for (let step = 0; step < 100 && !exit; step++) await delay(30);
    assert.equal(exit?.exitCode, 0, "Quickthorn quit through its pane shortcut");
    console.log("Native ConPTY managed folders product journey passed");
  } catch (error) {
    throw new Error(phase, { cause: error });
  } finally {
    if (term && !exit) {
      term.kill();
      for (let step = 0; step < 200 && !exit; step++) await delay(30);
    }
    data?.dispose();
    status?.dispose();
    screen?.dispose();
    await fixture.cleanup();
  }
}

main().then(() => process.exit(0), error => {
  console.error(error);
  process.exit(1);
});
