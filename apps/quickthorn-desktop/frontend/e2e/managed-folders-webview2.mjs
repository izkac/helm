/** Run with QUICKTHORN_DESKTOP_BIN and QUICKTHORN_CLI_BIN for the current Windows build. */
import { execFile, spawn } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { basename, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { chromium, expect as playwrightExpect } from "@playwright/test";
import { binaryFrom, exists, keepDays, keepUntil, managedFixture } from "../../../../scripts/e2e/managed-folders-fixture.mjs";

if (process.platform !== "win32") throw new Error("This journey requires Windows WebView2");
const runFile = promisify(execFile);
const expect = playwrightExpect.configure({ timeout: 15_000 });
const fixture = await managedFixture(await binaryFrom("QUICKTHORN_CLI_BIN"));
let desktop, browser, page;
let phase = "launch";
let launchError;
let stderr = "";
let exited = false;

try {
  const binary = await binaryFrom("QUICKTHORN_DESKTOP_BIN");
  const listener = createServer();
  await new Promise((done, reject) => listener.once("error", reject).listen(0, "127.0.0.1", done));
  const { port } = listener.address();
  await new Promise((done, reject) => listener.close(error => error ? reject(error) : done()));
  const catalog=process.env.QUICKTHORN_CAPTURE_DIR && process.env.QUICKTHORN_CAPTURE_TOOLS;
  if(catalog){
    const bin=join(fixture.env.LOCALAPPDATA,"probe-bin");
    await mkdir(bin);
    for(const key of Object.keys(fixture.env)) if(key.toLowerCase()==="path") delete fixture.env[key];
    fixture.env.PATH=bin+";"+join(process.env.SystemRoot,"System32");
    if(catalog==="all") for(const tool of ["cargo","sccache","go","gradle","npm","pnpm","pip","uv","jest","vitest","playwright"]){
      await writeFile(join(bin,tool+".cmd"),"@exit /b 127");
    }
  }
  desktop = spawn(binary, [fixture.start], {
    cwd: fixture.start,
    windowsHide: true,
    stdio: ["ignore", "ignore", "pipe"],
    env: { ...fixture.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` },
  });
  desktop.once("error", error => { launchError = error; });
  desktop.once("exit", () => { exited = true; });
  desktop.stderr.setEncoding("utf8").on("data", chunk => { stderr = (stderr + chunk).slice(-6000); });
  const deadline = Date.now() + 30_000;
  let attachError;
  while (!browser && Date.now() < deadline) {
    if (launchError) throw launchError;
    if (exited) throw new Error(`Quickthorn exited before WebView2 attached (${desktop.exitCode})`);
    try {
      browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { timeout: 1000 });
    } catch (error) {
      attachError = error;
      await delay(250);
    }
  }
  if (!browser) throw new Error("WebView2 did not publish its debugging endpoint", { cause: attachError });
  const context = browser.contexts()[0];
  page = context.pages()[0] ?? await context.waitForEvent("page", { timeout: 10_000 });
  page.setDefaultTimeout(10_000);

  const { keyboard } = page;
  const palette = page.getByRole("dialog", { name: "Command palette" });
  const settings = page.getByTestId("settings-overlay");
  const view = page.getByTestId("managed-folders");
  const folders = view.getByRole("listbox", { name: "Managed folders", exact: true });
  const plans = view.getByRole("listbox", { name: "Planned folders", exact: true });
  const pane = side => page.getByTestId(`pane-${side}-rows`);

  // Traverse real focus order and activate the focused button by keyboard.
  async function tabTo(target, direction = "Tab") {
    await expect(target).toBeVisible();
    for (let count = 0; count < 60; count++) {
      if (await target.evaluate(element => element === document.activeElement)) return;
      await keyboard.press(direction);
    }
    await expect(target).toBeFocused();
  }

  async function activate(button, direction = "Tab") {
    await expect(button).toBeEnabled();
    await tabTo(button, direction);
    await keyboard.press("Enter");
  }

  async function command(title) {
    await keyboard.press("Control+p");
    await expect(palette.getByRole("combobox", { name: "Filter commands" })).toBeFocused();
    await keyboard.type(title);
    await expect(palette.getByRole("option", { name: new RegExp(title, "i") }).first()).toHaveAttribute("aria-selected", "true");
    await keyboard.press("Enter");
    await expect(palette).toBeHidden();
  }

  async function selectFolder(name) {
    const target = folders.getByRole("option").filter({ hasText: name });
    await expect(target).toBeVisible();
    await expect(folders).toBeFocused();
    await keyboard.press("Home");
    for (let row = 0; row < await folders.getByRole("option").count(); row++) {
      if (await target.getAttribute("aria-selected") === "true") return target;
      await keyboard.press("ArrowDown");
    }
    await expect(target).toHaveAttribute("aria-selected", "true");
    return target;
  }

  await expect(pane("left").getByRole("option", { name: fixture.startMarker, exact: true })).toBeVisible();
  expect(new URL(page.url()).hostname, "The journey must use the packaged desktop WebView").toBe("tauri.localhost");
  const entry = await page.locator('script[type="module"][src]').getAttribute("src");
  expect(entry).toMatch(/^\.\/assets\/index-[\w-]+\.js$/);
  expect(await readFile(new URL("../dist/index.html", import.meta.url), "utf8")).toContain(`src="${entry}"`);

  phase = "isolated monitoring setup";
  await fixture.noConfigYet();
  async function openManagedSettings(setup = false) {
    await command("Open Settings");
    const managedSection = settings.locator("#settings-section-option-managed");
    for (let step = 0; step < 16 && await managedSection.getAttribute("aria-selected") !== "true"; step++) {
      await keyboard.press("ArrowDown");
    }
    await expect(managedSection).toHaveAttribute("aria-selected", "true");
    if (setup) {
      phase = "Developer Storage keyboard setup";
      const storage = settings.getByRole("region", {name: "Developer Storage"});
      const folder = storage.getByRole("textbox", { name: "Folder to monitor" });
      await tabTo(folder);
      await keyboard.type(fixture.root);
      await tabTo(storage.getByRole("checkbox", { name: /Check every five minutes/ }));
      await keyboard.press("Space");
      const all = storage.getByRole("checkbox", { name: "All detected tools" });
      if(catalog){
        const expected=catalog==="all"?11:0;
        await expect(storage.getByText(expected+" of "+expected+" selected")).toBeVisible();
        const cdp=await context.newCDPSession(page);
        for (const [mode, width, height, zoom] of [["light",1440,960,1],["contrast",1280,720,1],["narrow",1280,720,2]]) {
          await cdp.send("Emulation.setDeviceMetricsOverride",{width:width/zoom,height:height/zoom,deviceScaleFactor:zoom,mobile:false});
          await page.evaluate(theme=>document.documentElement.dataset.theme=theme,mode==="light"?"light":"dark");
          await page.emulateMedia({forcedColors:mode==="contrast"?"active":"none"});
          await expect.poll(()=>storage.evaluate(el=>el.scrollWidth<=el.clientWidth+1)).toBe(true);
          const review=storage.getByRole("button",{name:"Review setup"});
          await tabTo(review);
          await expect(review).toBeInViewport();
          await page.screenshot({path:join(process.env.QUICKTHORN_CAPTURE_DIR,catalog+"-"+mode+".png")});
        }
        // The catalog has eleven entries. Stress the narrow layout with one
        // extra presentation row, after the real selection checks have finished.
        if (expected === 11) {
          await storage.locator(".ds-tool").last().evaluate(row => {
            const extra = row.cloneNode(true);
            extra.querySelector("label").textContent = "Layout fixture";
            extra.querySelector("details").remove();
            row.after(extra);
            extra.scrollIntoView({block:"center"});
          });
          await expect(storage.locator(".ds-tool")).toHaveCount(12);
          await expect(storage.locator(".ds-tool").last()).toBeInViewport();
          expect(await storage.evaluate(el=>el.scrollWidth<=el.clientWidth+1)).toBe(true);
          await page.screenshot({path:join(process.env.QUICKTHORN_CAPTURE_DIR,"twelve-layout.png")});
        }
        console.log("Verified storage layout with "+expected+" installed tools");
        return;
      }
      await expect(all).toBeChecked();
      const cargo = storage.getByRole("checkbox", { name: "Monitor Cargo" });
      await tabTo(cargo);
      await keyboard.press("Space");
      await expect(cargo).not.toBeChecked();
      if (process.env.QUICKTHORN_CAPTURE_DIR) {
        const cdp = await context.newCDPSession(page);
        for (const [width, height, zoom] of [[1440, 960, 1], [1280, 720, 1], [1280, 720, 2]]) {
          await cdp.send("Emulation.setDeviceMetricsOverride", { width: width / zoom, height: height / zoom, deviceScaleFactor: zoom, mobile: false });
          await expect.poll(() => storage.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
          await page.screenshot({path:join(process.env.QUICKTHORN_CAPTURE_DIR, "setup-"+width+"-"+zoom+".png")});
        }
        await cdp.send("Emulation.clearDeviceMetricsOverride");
      }
      await activate(storage.getByRole("button", { name: "Review setup" }));
      await activate(storage.getByRole("button", { name: "Back" }));
      await expect(cargo).not.toBeChecked();
      await activate(storage.getByRole("button", { name: "Review setup" }));
      await expect(storage.getByText("Will check manually")).toBeVisible();
      await activate(storage.getByRole("button", { name: "Enable monitoring" }));
      await expect(storage.getByText("Manual checks only")).toBeVisible();
      expect((await fixture.storageStatus()).preferences.excludedTools).toContain("cargo");
      if (process.env.QUICKTHORN_CAPTURE_DIR) await page.screenshot({path:join(process.env.QUICKTHORN_CAPTURE_DIR, "overview.png")});
      const edit = storage.getByRole("button", {name:"Edit tools"});
      await activate(edit);
      await expect(cargo).not.toBeChecked();
      await activate(storage.getByRole("button", {name:"Cancel"}));
      await expect(edit).toBeFocused();
      await activate(storage.getByRole("button", { name: "Free space now" }));
      await expect(storage.getByRole("button", { name: "Delete permanently" })).toBeDisabled();
      await activate(storage.getByRole("button", { name: "Cancel" }));
      await fixture.noConfigYet();
      phase = "Developer Storage notices a missing schedule without restarting";
      // Simulate a missing installation in the disposable profile. Never
      // register, replace or remove a real Windows task from this test.
      const policy = join(fixture.env.LOCALAPPDATA, "quickthorn", "protection.local.json");
      const manual = await readFile(policy, "utf8");
      try {
        await writeFile(policy, JSON.stringify({ ...JSON.parse(manual), scheduled: true }));
        await expect(storage.getByText("Schedule needs repair", { exact: true })).toBeVisible({ timeout: 45000 });
        await expect(storage.getByRole("button", { name: "Repair schedule" })).toBeEnabled();
      } finally {
        await writeFile(policy, manual);
      }
    }
  }
  await openManagedSettings(true);
  if(!catalog) {
  await activate(settings.getByRole("button", { name: "Done", exact: true }));
  await expect(settings).toBeHidden();
  phase = "legacy migration";
  await fixture.addLegacyLocation();
  await fixture.savedReport();
  await fixture.originalFiles();
  const date = await page.evaluate(time => new Date(time).toLocaleDateString(), keepUntil.getTime());
  await openManagedSettings();
  phase = "settings search";
  const search = settings.getByTestId("settings-search-input");
  await tabTo(search, "Shift+Tab");
  await keyboard.type("keep");
  const key = `root.${basename(fixture.root)}.retain_days`;
  const result = settings.getByTestId(`settings-search-result-${key}`);
  await expect(result).toContainText("Keep for");
  for (let row = 0; row < await settings.getByRole("option").count() && await result.getAttribute("aria-selected") !== "true"; row++) {
    await keyboard.press("ArrowDown");
  }
  await expect(result).toHaveAttribute("aria-selected", "true");
  await keyboard.press("Enter");
  const keepControl = settings.locator(`[data-setting-id="${key}"]`);
  await expect(keepControl).toBeFocused();
  await expect(keepControl).toContainText(String(keepDays));
  await keyboard.press("Escape");
  await expect(settings).toBeHidden();

  phase = "open a folder and pin the other";
  await command("Managed Folders");
  const openRow = await selectFolder(fixture.move.name);
  await expect(openRow.locator("meter")).toBeVisible();
  await expect(view.locator("aside")).toContainText(fixture.move.name);
  await expect(view.locator("aside dt").filter({ hasText: "Keep until" })).toBeVisible();
  await expect(view.locator("aside")).toContainText(date);
  if (process.env.QUICKTHORN_CAPTURE_DIR) {
    await view.screenshot({path:join(process.env.QUICKTHORN_CAPTURE_DIR, "managed-folders.png")});
  }
  await keyboard.press("/");
  const filter = view.getByRole("searchbox", { name: "Filter folders" });
  await expect(filter).toBeFocused();
  // Measure before the async report can replace the loading message.
  const folderLeft = (await view.getByRole("button", { name: /^Sort by Folder/ }).boundingBox()).x;
  const loadingLeft = await filter.evaluate(input => {
    input.value = "no-matching-managed-folder";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const text = document.createRange();
    text.selectNodeContents(input.closest("dialog").querySelector('.shell-overlay__loading[role="status"]'));
    return text.getBoundingClientRect().left;
  });
  expect(loadingLeft).toBeCloseTo(folderLeft, 0);
  await expect(view.getByText("No matching folders.", { exact: false })).toBeVisible();
  await filter.fill(fixture.move.name);
  await expect(folders.getByRole("option")).toHaveCount(1);
  await expect(openRow).toBeVisible();
  await keyboard.press("ArrowDown");
  await expect(folders).toBeFocused();
  await keyboard.press("Enter");
  await expect(view).toBeHidden();
  await expect(pane("left").getByRole("option", { name: fixture.move.marker, exact: true })).toBeVisible();
  await expect(pane("right").getByRole("option", { name: fixture.startMarker, exact: true })).toBeVisible();
  await keyboard.press("Backspace");
  for (const folder of [fixture.move, fixture.keep]) {
    await expect(pane("left").getByRole("option", { name: folder.name, exact: true })).toBeVisible();
  }
  await expect(pane("left").getByRole("option", { name: fixture.move.marker, exact: true })).toHaveCount(0);
  await command("Managed Folders");
  await selectFolder(fixture.keep.name);
  await activate(view.getByTestId("managed-folders-keep"));
  await expect(view.getByTestId("managed-folders-group-reclaimable")).toHaveText("Reclaimable 1");
  await fixture.assertPinned();

  phase = "confirm a real cleanup plan";
  await activate(view.getByTestId("managed-folders-review"));
  await expect(view.getByTestId("managed-folders-plan-totals")).toHaveText(/1 to set aside \([^)]+\).*1 to keep.*0 report only/);
  await expect(plans.getByRole("option").filter({ hasText: fixture.move.name })).toContainText("Set aside");
  await expect(plans.getByRole("option").filter({ hasText: fixture.keep.name })).toContainText("Pinned in user settings");
  await expect(plans).toBeFocused();
  await keyboard.press("Enter");
  await fixture.originalFiles();
  expect(await fixture.quarantineReceipt()).toBeUndefined();
  await activate(view.getByTestId("managed-folders-confirm"));
  const outcome = view.getByRole("status").filter({ hasText: /^Set aside / });
  await expect(outcome).toHaveText(/Set aside \d+ folder/);
  const reasons = await view.locator("details.managed-folders__messages").allTextContents();
  expect(await outcome.textContent(), reasons.join("\n")).toContain("Set aside 1 folder");
  const quarantined = await fixture.quarantineReceipt();
  expect(quarantined).toBeDefined();

  phase = "undo from the Operations drawer";
  await activate(view.getByTestId("managed-folders-operations"));
  await expect(view).toBeHidden();
  const operations = page.getByRole("complementary", { name: "Operations" });
  await expect(operations).toBeVisible();
  await expect(operations.getByRole("tab", { name: /History/ })).toHaveAttribute("aria-selected", "true");
  // History summarizes renames. Open Details to verify the complete destination.
  await operations.getByRole("button", { name: "Details", exact: true }).press("Enter");
  await expect(page.getByText(quarantined, { exact: false }).first()).toBeVisible();
  await keyboard.press("Escape");
  await expect(page.getByText(quarantined, { exact: false })).toHaveCount(0);
  const undo = operations.getByTestId("drawer-undo");
  await expect(undo).toHaveAttribute("aria-disabled", "false");
  await expect(undo).toHaveAccessibleName(/Undo.*Ctrl\+Z/);
  // Return keyboard focus to the pane before invoking the global shortcut.
  await keyboard.press("Escape");
  await expect(operations).toBeHidden();
  await keyboard.press("Control+z");
  await expect.poll(async () => {
    try { await fixture.originalFiles(); return true; } catch { return false; }
  }).toBe(true);
  expect(await exists(quarantined)).toBe(false);
  await fixture.assertPinned();
  phase = "remove missing locations";
  const after = await fixture.effectiveSettings();
  await fixture.addMissingLocations();
  await openManagedSettings();
  await settings.locator("summary").filter({hasText:"Previous settings"}).press("Enter");
  const removeMissing = settings.getByTestId("managed-remove-missing");
  await activate(removeMissing);
  const review = settings.getByTestId("managed-missing-review");
  await expect(review.getByRole("listitem")).toHaveCount(2);
  await expect(review).toContainText("watch-one");
  await expect(review).toContainText("watch-two");
  await expect(settings.getByTestId("managed-missing-cancel")).toBeFocused();
  await keyboard.press("Enter");
  expect((await fixture.effectiveSettings()).roots).toHaveLength(3);
  await activate(removeMissing);
  await activate(settings.getByTestId("managed-missing-confirm"));
  await expect(settings.getByText(/Removed 2 missing locations/)).toBeVisible();
  expect(await fixture.effectiveSettings()).toEqual(after);
  await fixture.originalFiles();
  console.log("Windows WebView2 managed folders product journey passed");
  }
} catch (error) {
  const screen = page ? await page.locator("body").innerText({ timeout: 2000 }).catch(() => "") : "";
  throw new Error(`${phase}\n${screen.slice(-4500)}\n${stderr}`, { cause: error });
} finally {
  try {
    if (desktop?.pid && !exited) {
      await runFile("taskkill.exe", ["/PID", String(desktop.pid), "/T", "/F"], { windowsHide: true, timeout: 8000 })
        .catch(error => { if (!exited) throw error; });
    }
  } finally {
    await browser?.close().catch(() => undefined);
    await fixture.cleanup();
  }
}
