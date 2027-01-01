import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, readdir, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { dragInApp } from "./helpers/drag.ts";
import { nativeDragInput, nativeKeyInput } from "./helpers/nativeInput.ts";
import { confirmTransferRequest, nativeClickSelector, waitForMainWindow } from "./helpers/operations.ts";

const evidence = fileURLToPath(new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/operation-reconciliation/", import.meta.url));
const dist = fileURLToPath(new URL("../dist/", import.meta.url));
const names = ["alpha.txt", "bravo.txt", "charlie.txt", "delta.txt", "echo.txt", "zulu.txt"];
const row = (side: string, name: string) => `[data-testid="pane-${side}-rows"] .row[aria-label=${JSON.stringify(name)}]`;
const left = (name: string) => row("left", name);
const bytes = (name: string) => Buffer.from(`${name}:distinct-fixture-payload\n`);
const sha = (value: Buffer) => createHash("sha256").update(value).digest("hex");
type Fixture = SmokeFixture & { source: string; destination: string; trash: string };
let desktop: RunningDesktop | undefined;
let fixture: Fixture;
let page: TauriPage | undefined;
let stages: unknown[];

async function disk(root: string): Promise<Record<string, string>> {
  const result: Record<string, string> = {};
  async function visit(path: string, prefix: string): Promise<void> {
    let entries;
    try { entries = await readdir(path, { withFileTypes: true }); }
    catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return; throw error; }
    for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
      const relative = `${prefix}${entry.name}`;
      if (entry.isDirectory()) await visit(join(path, entry.name), `${relative}/`);
      else if (entry.isFile()) result[relative] = sha(await readFile(join(path, entry.name)));
    }
  }
  await visit(root, "");
  return result;
}

async function paneState() {
  return page!.evaluate(`(() => Object.fromEntries(["left", "right"].map(side => {
    const pane = document.querySelector('[data-testid="pane-' + side + '"]');
    return [side, {active: pane?.getAttribute("data-active"),
      path: pane?.querySelector('[aria-current="location"]')?.getAttribute("data-target"),
      rows: [...(pane?.querySelectorAll(".row") ?? [])].map(row => ({name: row.getAttribute("aria-label"),
        selected: row.classList.contains("row--selected"), current: row.classList.contains("row--cursor"),
        pendingCut: row.classList.contains("row--pending-cut")}))}];
  })))()`);
}

async function capture(label: string) {
  const screenshot = `${test.info().title}-${label}.png`;
  await page!.screenshot({ path: join(evidence, screenshot), fullPage: true });
  stages.push({ label, screenshot, disk: await disk(fixture.root), trash: await disk(fixture.trash), pane: await paneState() });
}

async function chosen(expected: string[], className = "row--selected") {
  await expect(async () => {
    const actual = await page!.evaluate(`Array.from(document.querySelectorAll('[data-testid="pane-left-rows"] .${className}')).map(row => row.getAttribute("aria-label")).sort()`);
    expect(actual).toEqual([...expected].sort());
  }).toPass({ timeout: 20_000 });
}

async function current(name: string) {
  await expect(page!.locator(left(name))).toHaveClass(/row--cursor/, { timeout: 20_000 });
}

async function mark(...selected: string[]) {
  for (const name of selected) await nativeClickSelector(page!, `${left(name)} .row__check`);
  await chosen(selected);
}

async function idle() {
  await expect(page!.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", { timeout: 30_000 });
}

async function file(path: string, name: string) {
  await expect(async () => expect(await readFile(path)).toEqual(bytes(name))).toPass({ timeout: 30_000 });
}

async function absent(path: string) {
  await expect(async () => {
    let exists = true;
    try { await readFile(path); } catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") exists = false; else throw error; }
    expect(exists).toBe(false);
  }).toPass({ timeout: 30_000 });
}

async function enter(side: "left" | "right", name: string, path: string) {
  await expect(page!.locator(row(side, name))).toBeVisible({ timeout: 20_000 });
  await nativeClickSelector(page!, row(side, name));
  await nativeKeyInput({ key: "Return" });
  await expect(page!.locator(`[data-testid="pane-${side}-breadcrumbs"] [aria-current="location"]`)).toHaveAttribute("data-target", path, { timeout: 20_000 });
}

async function skip() {
  await expect(page!.locator('.conflict-card [data-decision="Skip"]')).toBeVisible({ timeout: 30_000 });
  await nativeClickSelector(page!, '.conflict-card [data-decision="Skip"]');
  await idle();
}

async function queueDisk() { return disk(join(fixture.isolation, "queue")); }

test.describe("native operation reconciliation", () => {
  test.use({ mode: "tauri" });
  test.beforeEach(async () => {
    test.setTimeout(180_000);
    const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-reconcile-"));
    const root = join(isolation, "listing");
    const source = join(root, "source");
    const destination = join(root, "destination");
    const trash = join(isolation, "xdg-data", "Trash");
    await mkdir(source, { recursive: true });
    await mkdir(destination);
    for (const name of names) await writeFile(join(source, name), bytes(name));
    if (/01-copy|05-cut|07-newer/.test(test.info().title)) await writeFile(join(destination, "zulu.txt"), "original destination\n");
    const settingsFile = join(isolation, "settings.toml");
    await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n');
    fixture = { root, source, destination, trash, isolation, settingsFile, entryNames: ["source", "destination"] };
    stages = [];
    page = undefined;
    // Real pointer and key input: never on the display somebody works on.
    if (!process.env.QUICKTHORN_DESKTOP_BIN || (process.env.DISPLAY ?? ":0") === ":0") throw new Error("Select the exact binary and an isolated DISPLAY");
    desktop = await startDesktopWithFixture(fixture, 45_000, { XDG_DATA_HOME: join(isolation, "xdg-data"), WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
    await mkdir(evidence, { recursive: true });
  });

  test.afterEach(async () => {
    if (page) await capture(test.info().status === "passed" ? "final" : "failure");
    const assets = await disk(dist);
    await writeFile(join(evidence, `${test.info().title}.json`), JSON.stringify({
      status: test.info().status, errors: test.info().errors, fixture, stages,
      build: { binary: desktop?.binary, sha256: desktop ? sha(await readFile(desktop.binary)) : null,
        assets, display: process.env.DISPLAY, pid: desktop?.process.pid,
        input: "Native X11 XTest; read-only DOM inspection through Tauri fixture", date: new Date().toISOString(),
        viewport: page ? await page.evaluate("[innerWidth, innerHeight, devicePixelRatio]") : null },
    }, null, 2));
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  async function attach(tauriPage: Parameters<typeof waitForMainWindow>[0]) {
    page = await waitForMainWindow(tauriPage);
    await enter("right", "destination", fixture.destination);
    await enter("left", "source", fixture.source);
    await expect(page.locator(left("alpha.txt"))).toBeVisible();
    await capture("before");
  }

  test("01-copy-partial", async ({ tauriPage }) => {
    await attach(tauriPage);
    await mark("bravo.txt", "zulu.txt");
    await nativeKeyInput({ key: "F5" });
    await confirmTransferRequest(page!);
    await expect(page!.locator(".conflict-card")).toBeVisible({ timeout: 30_000 });
    await chosen(["bravo.txt", "zulu.txt"]);
    await capture("parked");
    await skip();
    await file(join(fixture.destination, "bravo.txt"), "bravo.txt");
    expect(await readFile(join(fixture.destination, "zulu.txt"), "utf8")).toBe("original destination\n");
    await chosen(["zulu.txt"]);
    for (const name of names) await file(join(fixture.source, name), name);
  });

  test("02-shift-drag-move", async ({ tauriPage }) => {
    await attach(tauriPage);
    await nativeClickSelector(page!, left("charlie.txt"));
    await current("charlie.txt");
    await mark("charlie.txt");
    await dragInApp(page!, `${left("charlie.txt")} .row__name`, '[data-testid="pane-right-rows"]', { shiftKey: true });
    await file(join(fixture.destination, "charlie.txt"), "charlie.txt");
    await absent(join(fixture.source, "charlie.txt"));
    await idle();
    await current("delta.txt");
    await chosen([]);
    await capture("moved");
    await nativeKeyInput({ key: "Down" });
    await current("echo.txt");
  });

  test("03-trash-undo", async ({ tauriPage }) => {
    await attach(tauriPage);
    await nativeClickSelector(page!, left("charlie.txt"));
    await mark("charlie.txt");
    await nativeKeyInput({ key: "Delete" });
    await expect(page!.getByTestId("confirm-delete-accept")).toBeVisible();
    await nativeClickSelector(page!, '[data-testid="confirm-delete-accept"]');
    await absent(join(fixture.source, "charlie.txt"));
    await idle();
    await current("delta.txt");
    await chosen([]);
    expect(Object.values(await disk(fixture.trash))).toContain(sha(bytes("charlie.txt")));
    await capture("trashed");
    await nativeKeyInput({ key: "z", ctrlKey: true });
    await file(join(fixture.source, "charlie.txt"), "charlie.txt");
    await idle();
    await current("delta.txt");
    await chosen([]);
    expect(Object.values(await disk(fixture.trash))).not.toContain(sha(bytes("charlie.txt")));
  });

  test("04-rename-undo", async ({ tauriPage }) => {
    await attach(tauriPage);
    await nativeClickSelector(page!, left("charlie.txt"));
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(page!.locator('[data-testid="pane-left-rows"] .row__rename-input')).toBeVisible();
    await nativeClickSelector(page!, '[data-testid="pane-left-rows"] .row__rename-input');
    await nativeKeyInput({ key: "a", ctrlKey: true });
    await nativeDragInput({ phase: "key", keys: ["y", "a", "n", "k", "e", "e", "period", "t", "x", "t"] });
    await nativeKeyInput({ key: "Return" });
    await file(join(fixture.source, "yankee.txt"), "charlie.txt");
    await absent(join(fixture.source, "charlie.txt"));
    await idle();
    await current("yankee.txt");
    await chosen([]);
    await capture("renamed");
    await nativeKeyInput({ key: "z", ctrlKey: true });
    await file(join(fixture.source, "charlie.txt"), "charlie.txt");
    await absent(join(fixture.source, "yankee.txt"));
    await idle();
    await current("charlie.txt");
    await chosen([]);
  });

  test("05-cut-paste", async ({ tauriPage }) => {
    await attach(tauriPage);
    await mark("bravo.txt", "zulu.txt");
    await nativeKeyInput({ key: "x", ctrlKey: true });
    await chosen(["bravo.txt", "zulu.txt"], "row--pending-cut");
    await chosen(["bravo.txt", "zulu.txt"]);
    await expect(page!.locator(`${left("bravo.txt")} .row__cut`)).toHaveText("Pending cut — waiting to be moved");
    await expect(page!.locator(left("bravo.txt"))).toHaveAttribute("aria-describedby", /-cut/);
    await capture("cut-staged");
    await nativeClickSelector(page!, '[data-testid="pane-right"] .tabstrip__label');
    await nativeKeyInput({ key: "v", ctrlKey: true });
    const clipboardMessage = page!.locator(".statusbar__error");
    await expect(clipboardMessage).toBeVisible();
    await expect(clipboardMessage).toHaveText(/^Queued move as job \d+\.$/);
    const queuedJob = (await clipboardMessage.textContent())?.match(/^Queued move as job (\d+)\.$/)?.[1];
    expect(queuedJob).toBeDefined();
    await skip();
    await file(join(fixture.destination, "bravo.txt"), "bravo.txt");
    await absent(join(fixture.source, "bravo.txt"));
    await file(join(fixture.source, "zulu.txt"), "zulu.txt");
    await chosen(["zulu.txt"], "row--pending-cut");
    await capture("pasted-partial");
    const filesBeforeRepeat = await disk(fixture.root);
    const queueBeforeRepeat = await queueDisk();
    await nativeKeyInput({ key: "v", ctrlKey: true });
    await expect(clipboardMessage).toBeVisible();
    await expect(clipboardMessage).toContainText(`This Cut already belongs to job ${queuedJob}.`);
    await idle();
    expect(await disk(fixture.root)).toEqual(filesBeforeRepeat);
    expect(await queueDisk()).toEqual(queueBeforeRepeat);
    await nativeClickSelector(page!, `${left("zulu.txt")} .row__check`);
    await nativeClickSelector(page!, `${left("echo.txt")} .row__check`);
    await chosen(["echo.txt"]);
    await nativeKeyInput({ key: "x", ctrlKey: true });
    await chosen(["echo.txt"], "row--pending-cut");
    await capture("replacement-cut-staged");
    await nativeKeyInput({ key: "Down" });
    await chosen(["echo.txt"], "row--pending-cut");
  });

  test("06-restore-selection", async ({ tauriPage }) => {
    await attach(tauriPage);
    await mark("bravo.txt", "delta.txt");
    await nativeKeyInput({ key: "F5" });
    await confirmTransferRequest(page!);
    for (const name of ["bravo.txt", "delta.txt"]) await file(join(fixture.destination, name), name);
    await idle();
    await chosen([]);
    await capture("copy-cleared");
    const filesBeforeRestore = await disk(fixture.root);
    const queueBeforeRestore = await queueDisk();
    await nativeClickSelector(page!, `${left("bravo.txt")} .row__name`, { button: 3 });
    const action = '[data-testid="context-menu-select-restore-previous"]';
    await expect(page!.locator(action)).toContainText("Restore Previous Selection");
    await capture("restore-offered");
    await nativeClickSelector(page!, action);
    await chosen(["bravo.txt", "delta.txt"]);
    expect(await disk(fixture.root)).toEqual(filesBeforeRestore);
    expect(await queueDisk()).toEqual(queueBeforeRestore);
  });

  test("07-newer-input", async ({ tauriPage }) => {
    await attach(tauriPage);
    await mark("bravo.txt", "zulu.txt");
    await nativeKeyInput({ key: "F5" });
    await confirmTransferRequest(page!);
    await expect(page!.locator(".conflict-card")).toBeVisible({ timeout: 30_000 });
    await nativeClickSelector(page!, `${left("echo.txt")} .row__check`);
    // The conflict card covers the middle of the row.
    await nativeClickSelector(page!, `${left("delta.txt")} .row__name`);
    await chosen(["bravo.txt", "echo.txt", "zulu.txt"]);
    await current("delta.txt");
    await capture("newer-input-while-parked");
    await skip();
    await file(join(fixture.destination, "bravo.txt"), "bravo.txt");
    await chosen(["bravo.txt", "echo.txt", "zulu.txt"]);
    await current("delta.txt");
    await nativeKeyInput({ key: "Down" });
    await current("echo.txt");
    await capture("newer-marks-and-cursor-preserved");
    await nativeKeyInput({ key: "F5" });
    await confirmTransferRequest(page!);
    await expect(page!.locator(".conflict-card")).toBeVisible({ timeout: 30_000 });
    // The open question owns the keyboard, so go up with the mouse.
    await nativeClickSelector(page!, `[data-testid="pane-left-breadcrumbs"] [data-target="${fixture.root}"]`);
    await expect(page!.locator('[data-testid="pane-left-breadcrumbs"] [aria-current="location"]')).toHaveAttribute("data-target", fixture.root);
    await nativeClickSelector(page!, left("destination"));
    await current("destination");
    await capture("navigated-while-parked");
    await nativeClickSelector(page!, ".conflict-card__apply input");
    await skip();
    await expect(page!.locator('[data-testid="pane-left-breadcrumbs"] [aria-current="location"]')).toHaveAttribute("data-target", fixture.root);
    await current("destination");
    await chosen([]);
  });
});
