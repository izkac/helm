/**
 * Background and accent color in the real webview: chosen on the Appearance
 * screen, painted, kept over a restart, and changed through `quickthorn-cli`.
 * Expected accent colors come from `quickthorn-cli settings accents` for the
 * same settings file, so the test holds no color values of its own.
 */
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readFile, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import type { AccentPalettes, AccentRoles } from "../src/generated/api.ts";
import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { waitForMainWindow } from "./helpers/operations.ts";

const TIMEOUT_MS = 15_000;
const CUSTOM = "#2A9D8F";
const REPO_ROOT = fileURLToPath(new URL("../../../../", import.meta.url));
const run = promisify(execFile);

/** `quickthorn-cli settings accents --json`. */
interface AccentReport {
  accent: string;
  background: string;
  colors: AccentPalettes;
}

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture;
/** Colors that must not follow the accent, read under Soft with Brass. */
let unchanged: Record<string, string>;
let chosen: Record<string, string>;

/** `QUICKTHORN_CLI_BIN`, or the newest CLI this repository has built. */
async function cliBinary(): Promise<string> {
  if (process.env.QUICKTHORN_CLI_BIN) return process.env.QUICKTHORN_CLI_BIN;
  const name = process.platform === "win32" ? "quickthorn-cli.exe" : "quickthorn-cli";
  const built: Array<{ path: string; time: number }> = [];
  for (const profile of ["release", "debug"]) {
    const path = join(REPO_ROOT, "target", profile, name);
    const found = await stat(path).catch(() => null);
    if (found) built.push({ path, time: found.mtimeMs });
  }
  built.sort((a, b) => b.time - a.time);
  if (!built[0]) throw new Error("quickthorn-cli not found. Build it: cargo build -p quickthorn-cli");
  return built[0].path;
}

async function settingsCli(...args: string[]): Promise<string> {
  return (await run(await cliBinary(), ["settings", "--store", fixture.settingsFile, ...args])).stdout;
}

/** What core resolves for the stored choices, in the fixture's theme. */
async function coreColors(): Promise<{ report: AccentReport; roles: AccentRoles }> {
  const report = JSON.parse(await settingsCli("accents", "--json")) as AccentReport;
  return { report, roles: report.colors.dark };
}

const rgb = (hex: string) => `rgb(${[1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)).join(", ")})`;

/** The colors the webview really computed. */
async function painted(page: TauriPage): Promise<Record<string, string>> {
  return JSON.parse(
    (await page.evaluate(`JSON.stringify((() => {
      const style = (selector) => {
        const element = document.querySelector(selector);
        return element ? getComputedStyle(element) : null;
      };
      const pane = '.pane[data-active="true"]';
      const token = (name) => {
        const probe = document.body.appendChild(document.createElement("span"));
        probe.style.color = "var(" + name + ")";
        const color = getComputedStyle(probe).color;
        probe.remove();
        return color;
      };
      const edge = style(pane + " .tabstrip")?.boxShadow ?? "";
      return {
        paneEdge: edge.match(/rgba?\\([^)]*\\)|[a-z]+\\([^)]*\\)/)?.[0] ?? edge,
        currentRow: style(pane + " .row--cursor")?.outlineColor ?? "",
        selection: style(pane + " .row--selected")?.backgroundColor ?? "",
        usageBar: style(pane + " .row:not(.row--selected) .usage-share-fill")?.backgroundColor ?? "",
        surface: getComputedStyle(document.body).backgroundColor,
        action: token("--action"),
        actionFill: token("--action-fill"),
        directory: token("--entry-dir"),
        selectionText: token("--selection-text"),
        selectedName: style(pane + " .row--selected .row__name")?.color ?? "",
        folderName: style(pane + " .row--dir:not(.row--selected) .row__name")?.color ?? "",
        selectedStroke: style(pane + ' .row--selected [data-icon-role="folder"] path')?.stroke ?? "",
        folderStroke: style(pane + ' .row:not(.row--selected) [data-icon-role="folder"] path')?.stroke ?? "",
        notice: token("--notice"),
        attention: token("--attention"),
        danger: token("--danger"),
      };
    })())`)) as string,
  ) as Record<string, string>;
}

const accentPart = (colors: Record<string, string>) => ({ paneEdge: colors.paneEdge, currentRow: colors.currentRow });
const fromCore = (roles: AccentRoles) => ({ paneEdge: rgb(roles.accent_edge), currentRow: rgb(roles.cursor_outline) });
const otherPart = (colors: Record<string, string>) => {
  const { paneEdge: _edge, currentRow: _row, surface: _surface, ...others } = colors;
  return others;
};

/** A marked row, the current row under it, and the folders' usage bars. */
async function openPanes(tauriPage: Parameters<typeof waitForMainWindow>[0]): Promise<TauriPage> {
  const page = await waitForMainWindow(tauriPage);
  const left = '[data-testid="pane-left-rows"]';
  await page.waitForSelector(`${left} .row[aria-label="alpha"]`, 30_000);
  await page.locator(`${left} .row[aria-label="alpha"]`).click();
  if ((await page.locator(`${left} .row--selected`).count()) === 0) await page.keyboard.press("Insert");
  await expect.poll(() => page.locator(`${left} .row--selected`).count(), { timeout: TIMEOUT_MS }).toBe(1);
  await page.keyboard.press("Alt+Shift+Enter");
  await expect
    .poll(() => page.locator(`${left} .row:not(.row--selected) .usage-share-fill`).count(), { timeout: TIMEOUT_MS })
    .toBeGreaterThan(0);
  return page;
}

const accentStyle = (page: TauriPage) =>
  page.evaluate(`JSON.stringify({
    text: document.getElementById("quickthorn-accent")?.textContent ?? "",
    edge: getComputedStyle(document.documentElement).getPropertyValue("--accent-edge").trim(),
  })`).then((value) => JSON.parse(value as string) as { text: string; edge: string });

async function expectCoreColors(page: TauriPage, why: string) {
  const { roles } = await coreColors();
  await expect.poll(async () => accentPart(await painted(page)), { message: why, timeout: TIMEOUT_MS }).toEqual(
    fromCore(roles),
  );
  // The runtime style element is applied, not only present.
  const style = await accentStyle(page);
  expect(style.text).toContain(`--accent-edge: ${roles.accent_edge};`);
  expect(style.edge).toBe(roles.accent_edge);
}

async function closeSettings(page: TauriPage) {
  await page.keyboard.press("Escape");
  await expect.poll(() => page.locator("dialog[open]").count(), { timeout: TIMEOUT_MS }).toBe(0);
}

async function openAppearance(page: TauriPage) {
  // The settings chord, not the palette: letters typed before the palette
  // takes focus go to the command line.
  await page.keyboard.press("Control+,");
  await expect(page.getByTestId("appearance-background-soft")).toBeVisible({ timeout: TIMEOUT_MS });
}

const storedSettings = () => expect.poll(() => readFile(fixture.settingsFile, "utf8"), { timeout: TIMEOUT_MS });

test.describe.serial("background and accent color", () => {
  test.use({ mode: "tauri" });

  test.beforeAll(async () => {
    const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-appearance-"));
    const root = join(isolation, "listing");
    for (const [folder, size] of [["alpha", 1_000], ["beta", 8_000], ["gamma", 64_000]] as const) {
      await mkdir(join(root, folder), { recursive: true });
      await writeFile(join(root, folder, "data.txt"), "x".repeat(size), "utf8");
    }
    const settingsFile = join(isolation, "settings.toml");
    // An explicit theme, so the device preference does not choose the colors.
    await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
    fixture = { root, entryNames: ["alpha", "beta", "gamma"], isolation, settingsFile };
  });
  // Each test is a fresh start of the app on the same files.
  test.beforeEach(async () => {
    desktop = await startDesktopWithFixture(fixture, 60_000, { WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
  });
  test.afterEach(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  test("Soft and a custom accent chosen on the Appearance screen are painted", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    const page = await openPanes(tauriPage);
    const standard = await painted(page);

    await openAppearance(page);
    await page.getByTestId("appearance-background-soft").click();
    await storedSettings().toContain('background = "soft"');
    await closeSettings(page);
    await expect.poll(async () => (await painted(page)).surface, { timeout: TIMEOUT_MS }).not.toBe(standard.surface);
    const brass = await painted(page);
    expect(standard.actionFill).toBe(standard.action);
    expect(brass.actionFill).not.toBe(brass.action);
    expect(standard.folderName).not.toBe(standard.directory);
    expect(brass.folderName).toBe(brass.directory);
    expect(brass.selectedName).toBe(brass.selectionText);
    expect(brass.folderStroke).toBe(brass.directory);
    expect(brass.selectedStroke).toBe(brass.selectionText);
    unchanged = otherPart(brass);
    for (const [name, color] of Object.entries(unchanged)) expect(color, name).not.toBe("");

    await openAppearance(page);
    const sample = page.locator(".appearance-sample .row--selected");
    await expect(sample).toBeVisible({ timeout: TIMEOUT_MS });
    expect(await page.evaluate(`getComputedStyle(document.querySelector(".appearance-sample .row--selected")).backgroundColor`))
      .toBe(brass.selection);
    await page.getByTestId("appearance-accent-custom").click();
    const picker = await page.evaluate(`document.querySelector(".appearance-accent__picker")?.type ?? ""`);
    expect(picker, "the webview has a native color input").toBe("color");
    const code = page.locator(".appearance-accent__code");
    await code.click();
    await code.fill(CUSTOM);
    await page.keyboard.press("Enter");
    await storedSettings().toContain(`accent = "${CUSTOM.toLowerCase()}"`);
    await closeSettings(page);

    const { report } = await coreColors();
    expect([report.accent, report.background]).toEqual([CUSTOM.toLowerCase(), "soft"]);
    await expectCoreColors(page, "the panes are drawn with the accent core resolved");
    chosen = await painted(page);
    expect(accentPart(chosen), "the accent changed what Brass painted").not.toEqual(accentPart(brass));
    expect(otherPart(chosen), "selection, progress and warning colors keep their values").toEqual(unchanged);
  });

  test("the same colors are there after a restart", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    const page = await openPanes(tauriPage);
    await expectCoreColors(page, "the restarted app uses the stored accent");
    await expect.poll(() => painted(page), { timeout: TIMEOUT_MS }).toEqual(chosen);

    // For the next start: change the same settings without the app.
    await stopDesktop(desktop!.process);
    await settingsCli("set", "ui.background", "standard");
    await settingsCli("set", "ui.accent", "violet");
  });

  test("a change made through the CLI is painted after reopening", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    const page = await openPanes(tauriPage);
    await expectCoreColors(page, "the reopened app uses the accent the CLI saved");
    const colors = await painted(page);
    const violet = JSON.parse(
      await settingsCli("accents", "--background", "standard", "--accent", "violet", "--json"),
    ) as AccentReport;
    expect(accentPart(colors), "the panes show the accent the CLI was told to save").toEqual(fromCore(violet.colors.dark));
    expect(accentPart(colors)).not.toEqual(accentPart(chosen));
    expect(colors.surface, "Standard is back").not.toBe(chosen.surface);
    expect(await page.evaluate(`document.documentElement.getAttribute("data-background")`)).toBeNull();

    // For the next start.
    await stopDesktop(desktop!.process);
    await settingsCli("set", "ui.theme", "night-quickthorn");
  });

  test("System follows the change the webview reports", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    const page = await openPanes(tauriPage);
    const theme = () => page.evaluate(`document.documentElement.getAttribute("data-theme")`);
    expect(await theme()).toBe("night-quickthorn");
    // An explicit dark theme also makes the native window dark. Choosing System
    // lets go of that, so on this light device the webview turns light.
    await page.evaluate(`(() => {
      const media = matchMedia("(prefers-color-scheme: dark)");
      window.__deviceChanges = [];
      media.addEventListener("change", () => window.__deviceChanges.push(media.matches));
    })()`);
    expect(await page.evaluate(`matchMedia("(prefers-color-scheme: dark)").matches`)).toBe(true);
    await openAppearance(page);
    await page.getByTestId("appearance-theme-system").click();
    await storedSettings().toContain('theme = "system"');
    await expect
      .poll(() => page.evaluate(`JSON.stringify(window.__deviceChanges)`), { timeout: TIMEOUT_MS })
      .toBe("[false]");
    await expect.poll(theme, { timeout: TIMEOUT_MS }).toBe("light");
  });

  test("Soft Night moves its filled tab with the active pane", async ({ tauriPage }) => {
    const page = await openPanes(tauriPage);
    await openAppearance(page);
    await page.getByTestId("appearance-theme-night-quickthorn").click();
    await page.getByTestId("appearance-background-soft").click();
    await closeSettings(page);
    await page.waitForSelector(':root[data-theme="night-quickthorn"][data-background="soft"]', TIMEOUT_MS);

    const tabs = () => page.evaluate(`[...document.querySelectorAll(".tabstrip__tab--active")]
      .map(tab => getComputedStyle(tab).backgroundColor)`);
    const { actionFill, surface } = await painted(page);
    expect(actionFill).not.toBe(surface);
    await expect.poll(tabs).toEqual([actionFill, surface]);
    await page.keyboard.press("Tab");
    await expect.poll(tabs).toEqual([surface, actionFill]);
  });
});
