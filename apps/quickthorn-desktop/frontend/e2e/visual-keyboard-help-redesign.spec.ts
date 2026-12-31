/**
 * Visual capture for the Keyboard Help redesign
 * (workspace-keyboard-help-redesign task 5.3/5.4).
 *
 * K01–K12 are generated composition references, not immutable goldens: this
 * spec never rewrites those PNGs and never blesses a live screenshot as a
 * pass/fail golden. What it does assert is measurable — dialog geometry, the
 * narrow-window swap, text/keycap contrast and no horizontal overflow at
 * 200% text — and it records every state it could not stage on this host as
 * an explicit limit rather than a silent gap.
 *
 * Evidence lands under design/workspace-refresh/evidence/workspace-keyboard-help-redesign/.
 */
import { execFile } from "node:child_process";
import { chmod, mkdir, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";

import type { Page } from "@playwright/test";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { contrastRatio, parseCssColor } from "./helpers/visualDiff.ts";
import { waitForIconsSettled } from "./helpers/iconSettle.ts";
import {
  REPO_ROOT,
  collectEnvironment,
  verifyBinaryFrontendAssets,
} from "./helpers/visualCapture.ts";
import { createVisualReferenceFixture } from "./helpers/visualFixture.ts";
import { expect, test } from "./fixtures.ts";

const execFileAsync = promisify(execFile);

const DESIGN_DIR = join(REPO_ROOT, "design/workspace-refresh");
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-keyboard-help-redesign");
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 60_000;
const ASSERT_TIMEOUT_MS = 20_000;

const CHILD_ENV: NodeJS.ProcessEnv = {
  TZ: "UTC",
  LC_ALL: "C.UTF-8",
  LANG: "C.UTF-8",
  WEBKIT_DISABLE_DMABUF_RENDERER: "1",
};

let desktop: RunningDesktop | undefined;

async function resizeTo(page: Page, width: number, height: number): Promise<boolean> {
  let wid: string | null = null;
  try {
    const { stdout } = await execFileAsync("wmctrl", ["-lp"]);
    for (const line of stdout.split("\n")) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 5 && parts[2] === String(desktop!.process.pid)) {
        wid = parts[0]!;
        break;
      }
    }
    if (!wid) return false;
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-b", "remove,maximized_vert,maximized_horz"]);
    await execFileAsync("wmctrl", ["-i", "-r", wid, "-e", `0,60,60,${width},${height}`]);
  } catch {
    return false;
  }
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    const current = (await page.evaluate("[innerWidth, innerHeight]")) as [number, number];
    if (current[0] === width && current[1] === height) return true;
    await new Promise((done) => setTimeout(done, 250));
  }
  return false;
}

async function openHelp(page: Page): Promise<void> {
  if ((await page.getByTestId("help-dialog").count()) > 0) return;
  await page.getByTestId("pane-left-rows").focus();
  await page.keyboard.press("F1");
  await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("help-result-count")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function closeHelp(page: Page): Promise<void> {
  if ((await page.getByTestId("help-dialog").count()) === 0) return;
  await page.getByTestId("help-close").click();
  await expect(page.getByTestId("help-dialog")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
}

async function captureDialog(page: Page, testId: string, name: string): Promise<void> {
  const clip = (await page.evaluate(`(() => {
    const el = document.querySelector('[data-testid="${testId}"]');
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  })()`)) as { x: number; y: number; width: number; height: number };
  await page.screenshot({ path: join(EVIDENCE, name), type: "png", clip });
}

async function setTheme(page: Page, theme: string, expected: string | null): Promise<void> {
  await page.getByTestId("toolbar-menu").click();
  await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await page.getByTestId(`toolbar-theme-${theme}`).click();
  await expect
    .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
    .toBe(expected);
  await page.keyboard.press("Escape");
}

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact e2e binary");
  await mkdir(EVIDENCE, { recursive: true });
  const fixture = await createVisualReferenceFixture({ theme: "light" });
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS, CHILD_ENV);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) {
    await chmod(desktop.fixture.isolation, 0o700).catch(() => undefined);
    await stopDesktop(desktop.process);
  }
});

test.describe("Keyboard Help visual capture", () => {
  test.use({ mode: "tauri" });

  test("captures K01–K12 composition states without blessing goldens", async ({ tauriPage }) => {
    test.setTimeout(420_000);
    if (!desktop) throw new Error("desktop did not start");

    const frontend = await verifyBinaryFrontendAssets(desktop.binary);
    expect(frontend.assets.length).toBeGreaterThan(0);
    expect(frontend.assets.every((asset) => asset.embeddedInBinary)).toBe(true);

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: 30_000 },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("pane-left-rows").locator(".row").first()).toBeVisible({
      timeout: 30_000,
    });
    await waitForIconsSettled(page);

    const notes: Record<string, unknown> = {
      goldens: "not established — live captures are diagnostic evidence only",
      mockups: "K01–K12 in design/workspace-refresh are composition references, not pixel goldens",
    };

    // K01 — browse all commands.
    await openHelp(page);
    const geometry = (await page.evaluate(`(() => {
      const dialog = document.querySelector('[data-testid="help-dialog"]');
      const r = dialog.getBoundingClientRect();
      const surface = getComputedStyle(dialog).backgroundColor;
      const title = document.querySelector('.help-overlay__results-title');
      const rowTitle = document.querySelector('.help-overlay__command-title');
      const cap = document.querySelector('.help-overlay__binding-cap');
      const current = document.querySelector('.help-overlay__category--current');
      const body = document.querySelector('.help-overlay__body');
      const footer = document.querySelector('.help-overlay__footer');
      return {
        width: r.width,
        height: r.height,
        viewport: [innerWidth, innerHeight],
        surface,
        titleColor: getComputedStyle(title).color,
        rowColor: getComputedStyle(rowTitle).color,
        capColor: getComputedStyle(cap).color,
        capSurface: getComputedStyle(cap).backgroundColor,
        currentColor: getComputedStyle(current).color,
        currentSurface: getComputedStyle(current).backgroundColor,
        rowHeight: document.querySelector('.help-overlay__row').getBoundingClientRect().height,
        bodyScrolls: body.scrollHeight > body.clientHeight,
        footerVisible: footer.getBoundingClientRect().bottom <= r.bottom + 1,
        sidebar: document.querySelectorAll('.help-overlay__category').length,
        categories: Array.from(document.querySelectorAll('.help-overlay__category-label')).map((el) => el.textContent.trim()),
      };
    })()`)) as {
      width: number;
      height: number;
      viewport: [number, number];
      surface: string;
      titleColor: string;
      rowColor: string;
      capColor: string;
      capSurface: string;
      currentColor: string;
      currentSurface: string;
      rowHeight: number;
      bodyScrolls: boolean;
      footerVisible: boolean;
      sidebar: number;
      categories: string[];
    };

    expect(geometry.categories).toEqual([
      "All commands",
      "Files",
      "Navigation",
      "Panes",
      "Selection",
      "Tabs & history",
      "Locations",
      "Interface",
    ]);
    expect(geometry.width).toBeLessThanOrEqual(1040);
    expect(geometry.height).toBeLessThanOrEqual(720);
    expect(geometry.rowHeight).toBeGreaterThanOrEqual(40);
    expect(geometry.footerVisible).toBe(true);

    const textContrast = contrastRatio(
      parseCssColor(geometry.rowColor),
      parseCssColor(geometry.surface),
    );
    const capContrast = contrastRatio(
      parseCssColor(geometry.capColor),
      parseCssColor(geometry.capSurface),
    );
    const currentContrast = contrastRatio(
      parseCssColor(geometry.currentColor),
      parseCssColor(geometry.currentSurface),
    );
    expect(textContrast, `row title contrast ${textContrast}`).toBeGreaterThanOrEqual(4.5);
    expect(capContrast, `keycap contrast ${capContrast}`).toBeGreaterThanOrEqual(4.5);
    expect(
      currentContrast,
      `selected category contrast ${currentContrast}`,
    ).toBeGreaterThanOrEqual(4.5);
    notes.k01 = {
      capture: "k01-daylight.png",
      ...geometry,
      textContrast,
      capContrast,
      currentContrast,
    };
    await page.screenshot({ path: join(EVIDENCE, "k01-window.png"), type: "png" });
    await captureDialog(page, "help-dialog", "k01-daylight.png");

    // K02 — one category, with the navigation order unchanged.
    await page.getByTestId("help-category-panes").click();
    await expect(page.getByTestId("help-results-title")).toHaveText("Panes");
    notes.k02 = {
      capture: "k02-category.png",
      count: await page.getByTestId("help-result-count").innerText(),
    };
    await captureDialog(page, "help-dialog", "k02-category.png");
    await page.getByTestId("help-category-all").click();

    // K03 — search results with their category as secondary context.
    await page.getByTestId("help-search").fill("copy");
    await expect(page.getByTestId("help-results-title")).toHaveText("Search results");
    notes.k03 = {
      capture: "k03-search.png",
      count: await page.getByTestId("help-result-count").innerText(),
    };
    await captureDialog(page, "help-dialog", "k03-search.png");

    // K05 — no matches, with recovery for the query and for all filters.
    await page.getByTestId("help-search").fill("teleport");
    await expect(page.getByTestId("help-no-matches")).toBeVisible();
    await expect(page.getByTestId("help-clear-search")).toBeVisible();
    notes.k05 = { capture: "k05-empty.png" };
    await captureDialog(page, "help-dialog", "k05-empty.png");
    await page.getByTestId("help-clear-search").click();

    // K04 — commands without shortcuts, and the route to Keymap.
    await page.getByTestId("help-unassigned").check();
    await expect(page.getByTestId("help-results-title")).toHaveText("Commands without shortcuts");
    await expect(page.getByTestId("help-unassigned-hint")).toBeVisible();
    notes.k04 = {
      capture: "k04-unassigned.png",
      count: await page.getByTestId("help-result-count").innerText(),
    };
    await captureDialog(page, "help-dialog", "k04-unassigned.png");
    await page.getByTestId("help-unassigned").uncheck();

    // Combined-filter recovery: category + checkbox with no match offers
    // Reset filters as well as Clear search.
    await page.getByTestId("help-category-files").click();
    await page.getByTestId("help-unassigned").check();
    await page.getByTestId("help-search").fill("zzz-no-such-command");
    await expect(page.getByTestId("help-no-matches")).toBeVisible();
    await expect(page.getByTestId("help-reset-filters")).toBeVisible();
    notes.combinedEmpty = { capture: "k05-combined.png" };
    await captureDialog(page, "help-dialog", "k05-combined.png");
    await page.getByTestId("help-reset-filters").click();
    await expect(page.getByTestId("help-results-title")).toHaveText("All commands");

    // K09 — details expanded, with the customization route.
    await page.getByTestId("help-search").fill("swap");
    await expect(page.getByTestId("help-command-panel-swap")).toBeVisible();
    await page.getByTestId("help-details-panel-swap").click();
    await expect(page.getByTestId("help-details-panel-panel.swap")).toBeVisible();
    notes.k09 = { capture: "k09-details.png" };
    await captureDialog(page, "help-dialog", "k09-details.png");

    // K12 — the contextual Keymap destination.
    await page.getByTestId("help-customize-panel.swap").click();
    await expect(page.getByTestId("settings-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("settings-back-to-help")).toBeVisible();
    notes.k12 = { capture: "k12-keymap.png" };
    await captureDialog(page, "settings-overlay", "k12-keymap.png");
    await page.getByTestId("settings-back-to-help").click();
    await expect(page.getByTestId("help-dialog")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    notes.returnAfterVisit = {
      capture: "k12-return.png",
      retainedQuery: await page.getByTestId("help-search").inputValue(),
    };
    await captureDialog(page, "help-dialog", "k12-return.png");
    await page.getByTestId("help-search").fill("");

    // 200% text — everything wraps, nothing scrolls sideways.
    await page.evaluate(`document.documentElement.style.fontSize = "200%"`);
    await captureDialog(page, "help-dialog", "text-200.png");
    const overflow = (await page.evaluate(`(() => {
      const dialog = document.querySelector('[data-testid="help-dialog"]');
      const body = document.querySelector('.help-overlay__body');
      return {
        dialog: dialog.scrollWidth > dialog.clientWidth + 1,
        body: body.scrollWidth > body.clientWidth + 1,
        closeVisible: document.querySelector('[data-testid="help-close"]').getBoundingClientRect().width > 0,
        doneVisible: document.querySelector('[data-testid="help-done"]').getBoundingClientRect().width > 0,
      };
    })()`)) as { dialog: boolean; body: boolean; closeVisible: boolean; doneVisible: boolean };
    expect(overflow.dialog, "200% text must wrap, not scroll sideways").toBe(false);
    expect(overflow.body, "200% text must wrap inside the result body").toBe(false);
    expect(overflow.closeVisible && overflow.doneVisible).toBe(true);
    notes.text200 = { capture: "text-200.png", ...overflow };
    await page.evaluate(`document.documentElement.style.fontSize = ""`);
    await closeHelp(page);

    // K10 — Night, and the neutral Dark / System resolutions.
    await setTheme(page, "night-quickthorn", "night-quickthorn");
    await openHelp(page);
    notes.k10 = { capture: "k10-night.png", theme: await page.getAttribute("html", "data-theme") };
    await page.screenshot({ path: join(EVIDENCE, "k10-window.png"), type: "png" });
    await captureDialog(page, "help-dialog", "k10-night.png");
    await closeHelp(page);

    await setTheme(page, "dark", "dark");
    await openHelp(page);
    notes.dark = { capture: "dark.png" };
    await captureDialog(page, "help-dialog", "dark.png");
    await closeHelp(page);

    await setTheme(
      page,
      "system",
      (await page.evaluate(`matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`)) as string,
    );
    await openHelp(page);
    notes.system = { capture: "system.png", stored: "system" };
    await captureDialog(page, "help-dialog", "system.png");
    await closeHelp(page);

    await setTheme(page, "light", "light");

    // K11 — 960×720, where the sidebar becomes a labelled selector.
    const narrow = await resizeTo(page, 960, 720);
    if (narrow) {
      await openHelp(page);
      const narrowGeom = (await page.evaluate(`(() => {
        const dialog = document.querySelector('[data-testid="help-dialog"]');
        const r = dialog.getBoundingClientRect();
        const body = document.querySelector('.help-overlay__body');
        return {
          width: r.width,
          height: r.height,
          viewport: [innerWidth, innerHeight],
          selector: document.querySelectorAll('[data-testid="help-category-select"]').length,
          sidebar: document.querySelectorAll('.help-overlay__sidebar').length,
          horizontalOverflow: body.scrollWidth > body.clientWidth + 1,
          searchVisible: document.querySelector('[data-testid="help-search"]').getBoundingClientRect().width > 0,
          doneVisible: document.querySelector('[data-testid="help-done"]').getBoundingClientRect().width > 0,
        };
      })()`)) as {
        width: number;
        height: number;
        viewport: [number, number];
        selector: number;
        sidebar: number;
        horizontalOverflow: boolean;
        searchVisible: boolean;
        doneVisible: boolean;
      };
      expect(narrowGeom.selector).toBe(1);
      expect(narrowGeom.sidebar).toBe(0);
      expect(narrowGeom.horizontalOverflow).toBe(false);
      expect(narrowGeom.searchVisible && narrowGeom.doneVisible).toBe(true);
      expect(narrowGeom.width).toBeLessThanOrEqual(960 - 32);
      notes.k11 = { capture: "k11-narrow.png", ...narrowGeom };
      await page.screenshot({ path: join(EVIDENCE, "k11-window.png"), type: "png" });
      await captureDialog(page, "help-dialog", "k11-narrow.png");
      await closeHelp(page);
    } else {
      notes.k11 = {
        capture: null,
        verdict: "limit — wmctrl did not take the 960×720 request on this host",
      };
    }

    // Short window: the recovery and dismissal controls stay reachable.
    const short = narrow ? await resizeTo(page, 1024, 600) : false;
    if (short) {
      await openHelp(page);
      const shortGeom = (await page.evaluate(`(() => {
        const dialog = document.querySelector('[data-testid="help-dialog"]');
        const r = dialog.getBoundingClientRect();
        const done = document.querySelector('[data-testid="help-done"]').getBoundingClientRect();
        const search = document.querySelector('[data-testid="help-search"]').getBoundingClientRect();
        return {
          viewport: [innerWidth, innerHeight],
          dialogHeight: r.height,
          doneInside: done.bottom <= innerHeight + 1 && done.height > 0,
          searchInside: search.bottom <= innerHeight + 1 && search.height > 0,
        };
      })()`)) as {
        viewport: [number, number];
        dialogHeight: number;
        doneInside: boolean;
        searchInside: boolean;
      };
      expect(shortGeom.doneInside && shortGeom.searchInside).toBe(true);
      notes.shortWindow = { capture: "short-window.png", ...shortGeom };
      await captureDialog(page, "help-dialog", "short-window.png");
      await closeHelp(page);
    } else {
      notes.shortWindow = {
        capture: null,
        verdict: "limit — window manager did not take the short-window request on this host",
      };
    }

    notes.k06 = {
      verdict: "limit — Query::Commands resolves before a Loading shortcuts… frame can be captured",
      coveredBy: "helpLoad.test.ts loading snapshot and HelpOverlay.source.test.ts disabled controls",
    };
    notes.k07 = {
      verdict: "limit — the registry is in-memory after boot; no supported seam injects a failed Commands query in a running window",
      coveredBy: "helpLoad.test.ts error/retry/stale-completion coverage",
    };
    notes.k08 = {
      verdict: "limit — a successful empty registry cannot be produced by the shipped core",
      coveredBy: "helpLoad.test.ts empty-registry state and help.test.ts count copy",
    };
    notes.missingKeymapTarget = {
      verdict: "limit — the handoff target always exists in the live registry",
      coveredBy: "keymap.test.ts keymapTargetIndex and the KeymapSection source guard",
    };

    await writeFile(
      join(EVIDENCE, "environment.json"),
      `${JSON.stringify(
        await collectEnvironment({
          binaryPath: desktop.binary,
          purpose: "workspace-keyboard-help-redesign",
          childEnv: CHILD_ENV,
        }),
        null,
        2,
      )}\n`,
    );
    await writeFile(join(EVIDENCE, "comparison.json"), `${JSON.stringify(notes, null, 2)}\n`);
    await writeFile(
      join(EVIDENCE, "README.md"),
      [
        "# Keyboard Help evidence",
        "",
        "Live webview captures for `workspace-keyboard-help-redesign`.",
        "K01–K12 generated mockups stay proposed composition references.",
        "These PNGs are **not regression goldens**.",
        "",
        "- K01 all commands (Daylight): `k01-daylight.png` (window `k01-window.png`)",
        "- K02 one category: `k02-category.png`",
        "- K03 search results: `k03-search.png`",
        "- K04 without shortcuts: `k04-unassigned.png`",
        "- K05 no matches: `k05-empty.png`, combined filters `k05-combined.png`",
        "- K09 details + customization route: `k09-details.png`",
        "- K10 Night: `k10-night.png` (window `k10-window.png`)",
        "- K11 960×720: `k11-narrow.png` (window `k11-window.png`)",
        "- K12 contextual Keymap: `k12-keymap.png`, return `k12-return.png`",
        "- Neutral Dark: `dark.png` · System stored choice: `system.png`",
        "- 200% text: `text-200.png` · short window: `short-window.png`",
        "- K06/K07/K08 and the missing-target state: unit-tested; runtime frames recorded as limits in `comparison.json`",
        "",
      ].join("\n"),
    );
  });
});
