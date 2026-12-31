/**
 * Visual capture for the Settings popover (workspace-settings-menu-redesign
 * task 4.3). S01–S07 generated mockups are composition references, not
 * immutable goldens — this spec never rewrites those PNGs and never treats
 * the first live screenshot as a pass/fail golden.
 *
 * Evidence lands under design/workspace-refresh/evidence/workspace-settings-menu-redesign/.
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
const EVIDENCE = join(DESIGN_DIR, "evidence/workspace-settings-menu-redesign");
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

async function openMenu(page: Page): Promise<void> {
  const popover = page.getByTestId("toolbar-settings-popover");
  if ((await popover.count()) > 0) return;
  await page.getByTestId("toolbar-menu").click();
  await expect(popover).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  await expect(page.getByTestId("toolbar-theme-list")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
}

async function capturePopover(page: Page, name: string): Promise<void> {
  const clip = (await page.evaluate(`(() => {
    const el = document.querySelector('[data-testid="toolbar-settings-popover"]');
    const r = el.getBoundingClientRect();
    return { x: r.x, y: r.y, width: r.width, height: r.height };
  })()`)) as { x: number; y: number; width: number; height: number };
  await page.screenshot({
    path: join(EVIDENCE, name),
    type: "png",
    clip,
  });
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

test.describe("Settings popover visual capture", () => {
  test.use({ mode: "tauri" });

  test("captures S01–S07 composition states without blessing goldens", async ({ tauriPage }) => {
    test.setTimeout(300_000);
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
      mockups: "S01–S07 in design/workspace-refresh are composition references, not pixel goldens",
    };

    await openMenu(page);
    const geometry = (await page.evaluate(`(() => {
      const pop = document.querySelector('[data-testid="toolbar-settings-popover"]');
      const r = pop.getBoundingClientRect();
      const title = document.getElementById("toolbar-settings-title");
      const more = document.querySelector('[data-testid="toolbar-menu-more-appearance"]');
      const surface = getComputedStyle(pop).backgroundColor;
      const titleColor = title ? getComputedStyle(title).color : null;
      const moreColor = more ? getComputedStyle(more).color : null;
      return {
        width: r.width,
        height: r.height,
        left: r.left,
        top: r.top,
        viewport: [innerWidth, innerHeight],
        insetRight: innerWidth - r.right,
        surface,
        titleColor,
        moreColor,
        labels: [...pop.querySelectorAll(".toolbar-popover__theme-name, .toolbar-popover__action-title, .toolbar-popover__title, .toolbar-popover__heading, .toolbar-popover__more")]
          .map((el) => el.textContent.trim()),
      };
    })()`)) as {
      width: number;
      height: number;
      left: number;
      top: number;
      viewport: [number, number];
      insetRight: number;
      surface: string;
      titleColor: string | null;
      moreColor: string | null;
      labels: string[];
    };

    expect(geometry.width).toBeGreaterThanOrEqual(300);
    expect(geometry.width).toBeLessThanOrEqual(350);
    expect(geometry.insetRight).toBeGreaterThanOrEqual(11);
    expect(geometry.labels).toEqual(expect.arrayContaining([
      "Settings",
      "Theme",
      "Daylight",
      "Night Quickthorn",
      "System",
      "Dark",
      "More appearance settings",
    ]));

    const titleContrast = contrastRatio(
      parseCssColor(geometry.titleColor ?? "rgb(0,0,0)"),
      parseCssColor(geometry.surface),
    );
    const moreContrast = contrastRatio(
      parseCssColor(geometry.moreColor ?? "rgb(0,0,0)"),
      parseCssColor(geometry.surface),
    );
    expect(titleContrast, `Settings title contrast ${titleContrast}`).toBeGreaterThanOrEqual(4.5);
    expect(moreContrast, `More appearance contrast ${moreContrast}`).toBeGreaterThanOrEqual(4.5);
    notes.s01 = { capture: "s01-daylight.png", width: geometry.width, titleContrast, moreContrast };
    await page.screenshot({ path: join(EVIDENCE, "s01-window.png"), type: "png" });
    await capturePopover(page, "s01-daylight.png");

    await page.getByTestId("toolbar-theme-list").focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("toolbar-theme-system")).toHaveClass(/toolbar-popover__theme--highlight/);
    expect(await page.getAttribute("html", "data-theme")).toBe("light");
    notes.s01Keyboard = "arrows moved highlight to System without committing Daylight";

    await chmod(desktop.fixture.isolation, 0o500);
    await page.getByTestId("toolbar-theme-night-quickthorn").click();
    await expect(page.getByTestId("toolbar-theme-save-error")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    notes.s04 = { capture: "s04-save-error.png", copy: await page.getByTestId("toolbar-theme-save-error").innerText() };
    await capturePopover(page, "s04-save-error.png");
    await chmod(desktop.fixture.isolation, 0o700);

    await page.keyboard.press("Escape");
    const narrow = await resizeTo(page, 960, 720);
    notes.s05 = narrow
      ? { capture: "s05-narrow.png", viewport: await page.evaluate("[innerWidth, innerHeight]") }
      : {
          capture: null,
          verdict: "limit — wmctrl did not take the 960×720 request on this host",
        };
    if (narrow) {
      await openMenu(page);
      const narrowGeom = (await page.evaluate(`(() => {
        const pop = document.querySelector('[data-testid="toolbar-settings-popover"]');
        const r = pop.getBoundingClientRect();
        return { width: r.width, maxHeight: r.height, insetRight: innerWidth - r.right, insetTop: r.top };
      })()`)) as { width: number; maxHeight: number; insetRight: number; insetTop: number };
      expect(narrowGeom.insetRight).toBeGreaterThanOrEqual(11);
      expect(narrowGeom.width).toBeLessThanOrEqual(350);
      await page.screenshot({ path: join(EVIDENCE, "s05-window.png"), type: "png" });
      await capturePopover(page, "s05-narrow.png");
      notes.s05 = { ...notes.s05, ...narrowGeom };
      await page.keyboard.press("Escape");
    }

    await page.keyboard.press("Escape");
    await openMenu(page);
    await page.getByTestId("toolbar-theme-night-quickthorn").click();
    await expect
      .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe("night-quickthorn");
    await page.getByTestId("toolbar-theme-list").focus();
    await page.keyboard.press("ArrowDown");
    notes.s02 = { capture: "s02-night.png", theme: await page.getAttribute("html", "data-theme") };
    await page.screenshot({ path: join(EVIDENCE, "s02-window.png"), type: "png" });
    await capturePopover(page, "s02-night.png");

    await page.getByTestId("toolbar-theme-dark").click();
    await expect
      .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe("dark");
    notes.sDark = { capture: "dark.png" };
    await capturePopover(page, "dark.png");

    await page.getByTestId("toolbar-theme-system").click();
    await expect
      .poll(async () => page.getAttribute("html", "data-theme"), { timeout: ASSERT_TIMEOUT_MS })
      .toBe(await page.evaluate(`matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light"`));
    notes.sSystem = { capture: "system.png", stored: "system", dataTheme: "the device's theme" };
    await capturePopover(page, "system.png");

    await page.evaluate(`document.documentElement.style.fontSize = "200%"`);
    await capturePopover(page, "text-200.png");
    const overflow = (await page.evaluate(`(() => {
      const pop = document.querySelector('[data-testid="toolbar-settings-popover"]');
      return pop.scrollWidth > pop.clientWidth + 1;
    })()`)) as boolean;
    expect(overflow, "200% text must wrap inside the popover rather than scroll sideways").toBe(false);
    notes.text200 = { capture: "text-200.png", horizontalOverflow: overflow };
    await page.evaluate(`document.documentElement.style.fontSize = ""`);

    notes.s03 = {
      verdict: "limit — theme writes complete faster than a stable Saving frame on this host",
      coveredBy: "settingsMenuTheme.test.ts Pending/Current copy",
    };
    notes.s06 = {
      verdict: "limit — Query::Settings resolves before a Loading theme… frame can be captured",
      coveredBy: "settingsMenuTheme.test.ts loading snapshot",
    };
    notes.s07 = {
      verdict:
        "limit — Query::Settings is in-memory after boot; chmod cannot inject a menu read failure",
      coveredBy: "settingsMenuTheme.test.ts read-error snapshot",
    };

    await writeFile(
      join(EVIDENCE, "environment.json"),
      `${JSON.stringify(await collectEnvironment({ binaryPath: desktop.binary, purpose: "workspace-settings-menu-redesign", childEnv: CHILD_ENV }), null, 2)}\n`,
    );
    await writeFile(join(EVIDENCE, "comparison.json"), `${JSON.stringify(notes, null, 2)}\n`);
    await writeFile(
      join(EVIDENCE, "README.md"),
      [
        "# Settings popover evidence",
        "",
        "Live webview captures for `workspace-settings-menu-redesign`.",
        "S01–S07 generated mockups stay proposed composition references.",
        "These PNGs are not regression goldens.",
        "",
        `- S01 Daylight: \`s01-daylight.png\` (window \`s01-window.png\`)`,
        `- S02 Night + keyboard highlight: \`s02-night.png\``,
        `- S04 save error: \`s04-save-error.png\``,
        `- S05 960×720: ${narrow ? "`s05-narrow.png`" : "not captured on this host"}`,
        `- Neutral Dark: \`dark.png\``,
        `- System stored choice: \`system.png\``,
        `- 200% text: \`text-200.png\``,
        `- S03/S06/S07: unit-tested; runtime frames recorded as limits in \`comparison.json\``,
        "",
      ].join("\n"),
    );
  });
});
