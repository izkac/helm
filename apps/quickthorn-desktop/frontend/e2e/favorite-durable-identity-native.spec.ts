import {mkdir, mkdtemp, readFile, rename, stat, statfs, writeFile} from "node:fs/promises";
import {join} from "node:path";
import {createHash} from "node:crypto";
import type {TauriPage} from "@srsholmes/tauri-playwright";
import {test, expect} from "./fixtures.ts";
import {startDesktopWithFixture, stopDesktop, type RunningDesktop} from "./helpers/app.ts";
import {nativeDragInput, nativeKeyInput} from "./helpers/nativeInput.ts";
import {nativeClickSelector} from "./helpers/operations.ts";

// A packaged Tauri/WebKitGTK loop. Queries only observe the shipped state;
// every accepted open/confirmation/decline/trash action uses real XTest input.
const picker = '[data-testid="favorites-picker"]';
const prompt = '[data-testid="favorite-relocation-prompt"]';
let desktop: RunningDesktop | undefined;
let page: TauriPage | undefined;
let isolation: string;
let output: string;
let rawOutput: string;
let origin: string;
let paths: Record<string, string>;
let records: Record<string, any>;

const row = (side: string, name: string) => `[data-testid="pane-${side}-rows"] .row[aria-label=${JSON.stringify(name)}]`;
const segments = (path: string) => path.split("/").filter(Boolean).map(value => ({kind: "text", value}));
const sha = (bytes: Buffer | string) => createHash("sha256").update(bytes).digest("hex");
function milestone(message: string) { console.log(`${records.theme}: ${message}`); }
async function query(value: unknown): Promise<any> {
  return JSON.parse(await page!.evaluate<string>(`window.__TAURI__.core.invoke("run_query",{query:${JSON.stringify(value)}}).then(JSON.stringify)`));
}
async function favorite(id: string) {
  const result = await query({Favorite: {id}});
  return {revision: result.Hotlist.revision, entry: result.Hotlist.entries[0]};
}
async function paneState() {
  const workspace = await query("Workspace");
  const windows = [];
  for (const side of ["left", "right"]) windows.push(await query({ListWindow: {tab: workspace.Workspace[side].active_tab, offset: 0, len: 50}}));
  return {workspace, windows};
}
async function commands() {
  return JSON.parse(await page!.evaluate<string>("JSON.stringify(window.__f7Commands)"));
}
async function openPicker(text = "") {
  await nativeKeyInput({key: "d", ctrlKey: true});
  await page!.waitForSelector('[data-testid="favorites-search"]:not(:disabled)', 20_000);
  if (text) await page!.getByTestId("favorites-search").fill(text);
  await expect(page!.getByTestId("favorites-search")).toHaveValue(text);
  if (text.startsWith("/")) await expect(page!.locator('#favorites-results [aria-selected="true"]')).toHaveAttribute("aria-label", new RegExp("Open path.*" + text));
  else if (text) await expect(page!.locator('#favorites-results [aria-selected="true"]')).toContainText(text);
}
async function openNamed(name: string, side: "left" | "right", witness: string) {
  await openPicker(name);
  await expect(page!.locator('#favorites-results [aria-selected="true"]')).toContainText(name);
  await nativeKeyInput({key: "Return"});
  await page!.waitForSelector(row(side, witness), 25_000);
  await expect(page!.locator(picker)).toHaveCount(0);
}
/** Escape clears the search text first and closes the picker after that. */
async function closePicker() {
  if (await page!.getByTestId("favorites-search").inputValue()) {
    await nativeKeyInput({key: "Escape"});
    await expect(page!.getByTestId("favorites-search")).toHaveValue("");
  }
  await nativeKeyInput({key: "Escape"});
  await expect(page!.locator(picker)).toHaveCount(0);
}
async function returnToOrigin() {
  await openPicker(origin);
  await nativeKeyInput({key: "Return"});
  await page!.waitForSelector(row("left", "origin-witness.txt"), 20_000);
  await expect(page!.locator(picker)).toHaveCount(0);
}
async function capture(label: string) {
  const path = join(output, records.theme + "-" + label + ".png");
  await page!.screenshot({path});
  records.captures.push(path.split("/").at(-1));
}
function sanitized(value: any, key = ""): any {
  if (/token|identity_hex|volume_key|reuse_guard/i.test(key)) return value == null ? value : "<redacted>";
  if (typeof value === "string") return value.replaceAll(isolation, "<fixture>");
  if (Array.isArray(value)) return value.map(item => sanitized(item));
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, sanitized(item, name)]));
  return value;
}

test.use({mode: "tauri"});
test.beforeEach(async ({}, info) => {
    test.setTimeout(240_000);
    const theme = info.title.includes("Daylight") ? "Daylight" : "Night";
    const setting = theme === "Daylight" ? "light" : "night-quickthorn";
    const base = "/tmp/Quickthorn-Favorites-Acceptance";
    await mkdir(base, {recursive: true});
    isolation = await mkdtemp(join(base, theme + "-"));
    output = process.env.QUICKTHORN_NATIVE_EVIDENCE || join(isolation, "evidence");
    rawOutput = process.env.QUICKTHORN_NATIVE_RAW || join(isolation, "raw-evidence");
    expect((await statfs(isolation)).type).toBe(0xef53);
    origin = join(isolation, "stable-origin");
    paths = {update: join(isolation, "work-folder"), decline: join(isolation, "decline-folder"), trash: join(isolation, "trash-parent", "owned-trash-folder")};
    await mkdir(origin);
    await writeFile(join(origin, "origin-witness.txt"), "stable independent origin\n");
    for (const [id, path] of Object.entries(paths)) {
      await mkdir(path, {recursive: true});
      await writeFile(join(path, id + "-witness.txt"), "actual " + id + " destination\n");
    }
    const settingsFile = join(isolation, "settings.toml");
    await writeFile(settingsFile, `version=1\n[ui]\ntheme="${setting}"\nfirst_run_seen=true\n`);
    const names = {update: "Renamed work", decline: "Declined work", trash: "Trashed work"};
    await writeFile(join(isolation, "hotlist.toml"), "version=2\nrevision=0\n" + Object.entries(paths).map(([id, path]) => `[[favorite]]\nid="f7-${id}"\nname=${JSON.stringify(names[id as keyof typeof names])}\n[favorite.target]\nkind="local"\nsegments=[${segments(path).map(part => `{kind="text",value=${JSON.stringify(part.value)}}`).join(",")}]\n`).join(""));
    await writeFile(join(isolation, "keymap.toml"), '[[binding]]\nchord="Ctrl+F"\ncommand="hotlist.go"\nargs={id="f7-decline"}\n');
    records = {theme, setting, checks: [], captures: [], fixtureFilesystem: "ext4", inputTransport: "existing private Xephyr and nativePointer.py XTest", status: "running"};
    await mkdir(output, {recursive: true});
    await mkdir(rawOutput, {recursive: true});
    desktop = await startDesktopWithFixture({root: origin, isolation, settingsFile, entryNames: ["origin-witness.txt"]}, 45_000, {XDG_DATA_HOME: join(isolation, "xdg-data"), WEBKIT_DISABLE_DMABUF_RENDERER: "1"});
    records.binary = {path: desktop.binary, sha256: sha(await readFile(desktop.binary))};
});
test.afterEach(async ({}, info) => {
    try {
      records.testStatus = info.status;
      records.errors = info.errors.map(error => error.message);
      if (page) records.finalDom = await page.content().catch(() => "unavailable");
      records.finalStore = await readFile(join(isolation, "hotlist.toml"), "utf8");
      const state = await readFile(join(isolation, "hotlist-state.toml")).catch(() => null);
      records.stateDisk = state ? {bytes: state.length, sha256: sha(state)} : null;
      await writeFile(join(rawOutput, records.theme + ".raw.json"), JSON.stringify({...records, isolation, rawState: state?.toString("utf8")}, null, 2) + "\n");
      await writeFile(join(output, records.theme + ".json"), JSON.stringify(sanitized(records), null, 2) + "\n");
    } finally {
      if (desktop) await stopDesktop(desktop.process);
      desktop = undefined;
      page = undefined;
    }
});

for (const theme of ["Daylight", "Night"] as const) {
  test(`F7 native ${theme} rename Update captured binding Escape and OS Trash`, async ({tauriPage}) => {
    const names = {update: "Renamed work", decline: "Declined work", trash: "Trashed work"};
    try {
      page = await (tauriPage as TauriPage).waitForWindow(window => window.label === "main", {timeout: 30_000});
      await page.waitForSelector(row("left", "origin-witness.txt"), 30_000);
      expect(await page.evaluate('document.documentElement.getAttribute("data-theme")')).toBe(records.setting);
      records.renderer = JSON.parse(await page.evaluate<string>('JSON.stringify({userAgent:navigator.userAgent,viewport:[innerWidth,innerHeight],dpr:devicePixelRatio,theme:document.documentElement.getAttribute("data-theme"),font:getComputedStyle(document.body).fontFamily})'));
      milestone("packaged webview ready");
      await page.evaluate(`(()=>{window.__f7Commands=[];window.__f7Events=[];const send=window.fetch;window.fetch=function(input,options){const url=String(input instanceof Request?input.url:input);if(url.startsWith('ipc:')&&url.endsWith('/dispatch_command'))window.__f7Commands.push(JSON.parse(options.body).command);return send.call(this,input,options)};for(const kind of ['click','keydown'])document.addEventListener(kind,event=>window.__f7Events.push({kind,key:event.key,trusted:event.isTrusted,target:event.target?.id||event.target?.getAttribute('data-testid')}),true);})()`);

      // Actual successful saved-favorite opens produce identity and health.
      for (const id of ["update", "decline", "trash"] as const) {
        await openNamed(names[id], "left", id + "-witness.txt");
        await expect(async () => {
          const saved = await favorite("f7-" + id);
          expect(saved.entry.identity.status).toBe("recorded");
          expect(saved.entry.health.last_outcome).toBe("success");
          expect(await readFile(join(isolation, "hotlist-state.toml"), "utf8")).toContain("f7-" + id);
        }).toPass({timeout: 25_000});
        milestone(`recorded native ${id} open`);
        await returnToOrigin();
      }
      // PluginClient has one response waiter. Keep its transport requests serial.
      records.initialRecorded = [];
      for (const id of ["update", "decline", "trash"]) records.initialRecorded.push(await favorite("f7-" + id));
      records.checks.push("Successful native saved opens durably recorded identity and health before filesystem mutation");

      const renamed = join(isolation, "renamed-work-folder-with-readable-full-candidate");
      await rename(paths.update, renamed);
      await openPicker(names.update);
      const beforeUpdate = await paneState();
      const metadataBefore = await favorite("f7-update");
      const updateStoreBefore = await readFile(join(isolation, "hotlist.toml"), "utf8");
      const beforeCommands = (await commands()).length;
      await nativeKeyInput({key: "Return"});
      await page.waitForSelector(prompt, 25_000);
      await expect(page.locator(prompt)).toContainText(renamed);
      await expect(page.getByTestId("favorite-relocation-pane")).toBeVisible();
      await expect(page.getByTestId("favorite-relocation-pane")).toHaveText("Left pane");
      await expect(page.getByTestId("favorites-search")).toHaveValue(names.update);
      expect(await paneState()).toEqual(beforeUpdate);
      expect(await readFile(join(isolation, "hotlist.toml"), "utf8")).toBe(updateStoreBefore);
      expect(await page.evaluate(`document.activeElement?.textContent`)).toBe("Update and open");
      await capture("relocation-prompt");
      await nativeKeyInput({key: "Return"});
      await page.waitForSelector(row("left", "update-witness.txt"), 25_000);
      await expect(page.getByTestId("favorite-saved")).toContainText("Saved");
      await expect(page.getByTestId("favorite-undo")).toBeEnabled();
      await expect(async () => {
        const saved = await favorite("f7-update");
        expect(saved.entry.path).toBe(renamed);
        expect(saved.revision).not.toBe(metadataBefore.revision);
        expect(saved.entry.health.last_outcome).toBe("success");
        expect(saved.entry.identity.status).toBe("recorded");
      }).toPass({timeout: 25_000});
      const updateCommands = (await commands()).slice(beforeCommands);
      expect(updateCommands.filter((command: any) => command.Execute?.id === "folders.open")).toHaveLength(1);
      expect(updateCommands.some((command: any) => command.Execute?.id === "hotlist.go")).toBe(false);
      expect(updateCommands.filter((command: any) => command.Execute?.id === "hotlist.relocate")).toHaveLength(1);
      expect(updateCommands.find((command: any) => command.Execute?.id === "hotlist.relocate").Execute.args.choice).toBe("update_and_open");
      records.update = {before: metadataBefore, after: await favorite("f7-update"), panes: await paneState(), commands: updateCommands, persisted: await readFile(join(isolation, "hotlist.toml"), "utf8")};
      expect(records.update.persisted).toContain('"renamed-work-folder-with-readable-full-candidate"');
      expect(records.update.persisted).not.toContain('"work-folder"');
      await expect(page.locator('#favorites-results [aria-selected="true"]')).toHaveAttribute("aria-label", /Opened today/);
      await capture("saved-health-undo");
      milestone("renamed target persisted and displayed with health and Undo");
      records.checks.push("Native Enter plus Update opened actual renamed witness listing, persisted changed target/revision, success health and ordinary Undo without redispatch");
      const edit = await page.getByTestId("favorite-saved").locator("button").filter({hasText: "Edit"}).boundingBox();
      expect(edit).toBeTruthy();
      await nativeDragInput({phase: "click", target: [edit!.x + edit!.width / 2, edit!.y + edit!.height / 2], scale: await page.evaluate("devicePixelRatio")});
      await page.waitForSelector('[data-testid="favorites-manager"]', 20_000);
      await expect(page.getByTestId("favorites-manager")).toContainText("Follows renames and moves on this volume");
      await expect(page.getByTestId("favorites-manager")).toContainText("Opened today");
      await expect(page.getByTestId("favorite-path")).toHaveValue(renamed);
      records.managerDetails = await page.getByTestId("favorites-manager").textContent();
      await capture("manager-recorded-details");
      await nativeKeyInput({key: "Escape"});
      await expect(page.getByTestId("favorites-manager")).toHaveCount(0);
      await closePicker();
      await returnToOrigin();

      // Exercise actual main.tsx outside-picker adoption from the right pane.
      const declined = join(isolation, "renamed-declined-folder");
      await rename(paths.decline, declined);
      await nativeClickSelector(page, row("right", "origin-witness.txt"));
      const declineBefore = await paneState();
      const storeBefore = await readFile(join(isolation, "hotlist.toml"), "utf8");
      const declineCommandStart = (await commands()).length;
      await nativeKeyInput({key: "f", ctrlKey: true});
      await page.waitForSelector(prompt, 25_000);
      await expect(page.locator(prompt)).toContainText(declined);
      await expect(page.getByTestId("favorite-relocation-pane")).toBeVisible();
      await expect(page.getByTestId("favorite-relocation-pane")).toHaveText("Right pane");
      await expect(page.locator('#favorites-results [aria-selected="true"]')).toContainText(names.decline);
      const selected = await page.locator('#favorites-results [aria-selected="true"]').getAttribute("id");
      const retainedQuery = await page.getByTestId("favorites-search").inputValue();
      expect(await paneState()).toEqual(declineBefore);
      await capture("captured-right-binding-prompt");
      await nativeKeyInput({key: "Escape"});
      await expect(page.locator(prompt)).toHaveCount(0);
      await expect(page.locator(picker)).toBeVisible();
      expect(await page.getByTestId("favorites-search").inputValue()).toBe(retainedQuery);
      expect(await page.locator('#favorites-results [aria-selected="true"]').getAttribute("id")).toBe(selected);
      expect(await page.evaluate("document.activeElement?.id")).toBe(selected);
      expect(await paneState()).toEqual(declineBefore);
      expect(await readFile(join(isolation, "hotlist.toml"), "utf8")).toBe(storeBefore);
      await expect(async () => expect((await favorite("f7-decline")).entry.health.last_outcome).toBe("failure")).toPass({timeout: 20_000});
      await expect(page.locator('#favorites-results [aria-selected="true"]')).toHaveAttribute("aria-label", /Couldn't open/);
      const declineCommands = (await commands()).slice(declineCommandStart);
      expect(declineCommands.filter((command: any) => command.Execute?.id === "hotlist.go")).toHaveLength(1);
      expect(declineCommands.some((command: any) => command.Execute?.id === "hotlist.relocate")).toBe(false);
      records.decline = {before: declineBefore, after: await paneState(), selected, retainedQuery, commands: declineCommands, favorite: await favorite("f7-decline"), storeBytesUnchanged: true};
      await capture("escape-declined");
      milestone("captured right binding declined with complete state intact");
      records.checks.push("Real assigned Ctrl+F captured the right pane and selected favorite; Escape preserved full panes, store, row, query and originating row focus");
      await closePicker();

      // Normal desktop Trash route, isolated XDG home, exact owned receipt.
      await nativeClickSelector(page, row("left", "origin-witness.txt"));
      await openPicker(join(isolation, "trash-parent"));
      await nativeKeyInput({key: "Return"});
      await page.waitForSelector(row("left", "owned-trash-folder"), 20_000);
      const sourceStat = await stat(paths.trash);
      await nativeClickSelector(page, row("left", "owned-trash-folder"));
      await nativeKeyInput({key: "Delete"});
      await page.waitForSelector('[data-testid="confirm-delete-accept"]', 20_000);
      await nativeClickSelector(page, '[data-testid="confirm-delete-accept"]');
      const trashObject = join(isolation, "xdg-data", "Trash", "files", "owned-trash-folder");
      const trashInfo = join(isolation, "xdg-data", "Trash", "info", "owned-trash-folder.trashinfo");
      await expect(async () => {
        expect(await stat(paths.trash).then(() => true, () => false)).toBe(false);
        const landed = await stat(trashObject);
        expect(landed.ino).toBe(sourceStat.ino);
        expect(landed.dev).toBe(sourceStat.dev);
        expect(await readFile(join(trashObject, "trash-witness.txt"), "utf8")).toBe("actual trash destination\n");
        expect(decodeURIComponent(await readFile(trashInfo, "utf8"))).toContain("Path=" + paths.trash);
      }).toPass({timeout: 25_000});
      await returnToOrigin();
      const trashBefore = await paneState();
      const trashMetadata = await readFile(join(isolation, "hotlist.toml"), "utf8");
      const trashCommandStart = (await commands()).length;
      await openPicker(names.trash);
      await nativeKeyInput({key: "Return"});
      const trashStatus = '[data-testid="favorite-relocation-status"]';
      await page.waitForSelector(trashStatus, 25_000);
      const trashMessage = await page.locator(trashStatus).textContent();
      expect(trashMessage).toMatch(/Trash|Folder not found/);
      expect(await page.locator(prompt).count()).toBe(0);
      expect(await page.getByRole("button", {name: "Update and open"}).count()).toBe(0);
      expect(await page.getByRole("button", {name: "Open once"}).count()).toBe(0);
      expect(await paneState()).toEqual(trashBefore);
      expect(await readFile(join(isolation, "hotlist.toml"), "utf8")).toBe(trashMetadata);
      const trashCommands = (await commands()).slice(trashCommandStart);
      expect(trashCommands.filter((command: any) => command.Execute?.id === "folders.open")).toHaveLength(1);
      expect(trashCommands.some((command: any) => command.Execute?.id === "hotlist.go")).toBe(false);
      expect(trashCommands.some((command: any) => command.Execute?.id === "hotlist.relocate")).toBe(false);
      const activation = trashCommands.find((command: any) => command.Execute?.id === "folders.open");
      const trashResult = await query({FolderOpen: {intent: activation.Execute.args.intent}});
      expect(["in_trash", "not_found"]).toContain(trashResult.FolderOpen.relocation.status);
      if (trashResult.FolderOpen.relocation.status === "not_found") expect(trashResult.FolderOpen.relocation.limited_coverage).toBe(true);
      await expect(async () => expect((await favorite("f7-trash")).entry.health.last_outcome).toBe("failure")).toPass({timeout: 20_000});
      await expect(page.locator('#favorites-results [aria-selected="true"]')).toHaveAttribute("aria-label", /Couldn't open/);
      records.trash = {message: trashMessage, result: trashResult, receipt: await readFile(trashInfo, "utf8"), exactOwnedObjectVerified: true, before: trashBefore, after: await paneState(), commands: trashCommands, storeBytesUnchanged: true};
      await capture("actual-trash-no-update");
      milestone("actual OS Trash lookup offered no update and preserved complete state");
      records.checks.push("Normal native Delete confirmation placed exact owned inode/witness in OS Trash; explicit favorite lookup offered no Update/Open once and preserved full stable-origin panes/store");
      records.events = JSON.parse(await page.evaluate<string>("JSON.stringify(window.__f7Events)"));
      expect(records.events.some((event: any) => event.key === "Enter" && event.trusted)).toBe(true);
      expect(records.events.some((event: any) => event.kind === "click" && event.trusted)).toBe(true);
      records.status = "passed";
    } catch (error) {
      records.status = "failed";
      records.error = error instanceof Error ? error.message : String(error);
      if (page) await capture("failure").catch(() => undefined);
      throw error;
    }
  });
}
