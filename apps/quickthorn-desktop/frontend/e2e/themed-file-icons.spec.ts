/** Real native icon delivery, decode fallback, and live independent icon size. */
import { appendFile, mkdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture } from "./helpers/fixture.ts";
import { clampedIconPx, rowHeightPx } from "./helpers/rowGeometry.ts";
import { expect, test } from "./fixtures.ts";

let desktop: RunningDesktop | undefined;
const evidence = fileURLToPath(new URL("../test-results/themed-file-icons/", import.meta.url));

test.beforeAll(async () => {
  const fixture = await createSmokeFixture();
  await writeFile(join(fixture.root, "picture.png"), "name-only icon lookup\n");
  await mkdir(join(fixture.root, "folder"));
  await writeFile(join(fixture.root, "README"), "suffixless file\n");
  await symlink("folder", join(fixture.root, "folder-link"));
  // Outside Windows the system's own icons are a choice, not the default.
  await appendFile(fixture.settingsFile, 'file_icon_set = "system"\n');
  desktop = await startDesktopWithFixture(fixture);
  await mkdir(evidence, { recursive: true });
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    await rm(desktop.fixture.isolation, { recursive: true, force: true });
  }
});

test.describe("themed file icons", () => {
  test.use({ mode: "tauri" });
  test("native themed images, bundled decode fallback, and persisted keyboard size", async ({ tauriPage }) => {
    if (!desktop) throw new Error("desktop did not start");
    const page = await tauriPage.waitForWindow(w => w.label === "main" || w.visible, { timeout: 30_000 });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    const textIcon = '[data-testid="pane-left"] [aria-label="alpha.txt"] img.row__icon';
    const pictureIcon = '[data-testid="pane-left"] [aria-label="picture.png"] img.row__icon';
    await expect(async () => {
      const icons = await page.evaluate(`(() => [${JSON.stringify(textIcon)}, ${JSON.stringify(pictureIcon)}].map(s => { const e = document.querySelector(s); return e && e.complete && e.naturalWidth > 0 ? e.src : null; }))()`);
      expect(icons[0]).toMatch(/^data:image\//);
      expect(icons[1]).toMatch(/^data:image\//);
      expect(icons[0]).not.toBe(icons[1]);
    }).toPass({ timeout: 15_000 });
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(textIcon)}).getBoundingClientRect().height`)).toBe(16);
    await expect(async () => {
      const decoded = await page.evaluate(`['folder', 'README'].map(name => {
        const img = document.querySelector('[data-testid="pane-left"] [aria-label="' + name + '"] img.row__icon');
        return !!img && img.complete && img.naturalWidth > 0;
      })`);
      expect(decoded).toEqual([true, true]);
    }).toPass({ timeout: 15_000 });
    await expect(page.locator('[data-testid="pane-left"] [aria-label="folder-link"] svg.row__icon')).toBeVisible();
    // A watcher generation change must reuse the resident type's image node;
    // clearing and restoring its URL remounts every same-type visible image.
    await page.evaluate(`window.__quickthornIconBeforeRefresh = document.querySelector(${JSON.stringify(textIcon)})`);
    await writeFile(join(desktop.fixture.root, "zz-icon-refresh.txt"), "watcher refresh\n");
    await expect(page.locator('[data-testid="pane-left"] [aria-label="zz-icon-refresh.txt"]')).toBeVisible();
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(textIcon)}) === window.__quickthornIconBeforeRefresh`)).toBe(true);
    await page.evaluate(`delete window.__quickthornIconBeforeRefresh`);
    const geometryScript = `(() => ({ viewport: [innerWidth, innerHeight], dpr: devicePixelRatio, font: getComputedStyle(document.body).fontFamily, density: document.documentElement.dataset.density ?? "default", rowHeight: getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim(), iconSize: getComputedStyle(document.documentElement).getPropertyValue("--row-icon").trim(), elements: [...document.querySelectorAll('.row, .panel__sort, .panel__breadcrumb, .shell-overlay__row')].slice(0,100).map(e => ({class: e.className, label: e.getAttribute('aria-label'), width: e.getBoundingClientRect().width, height: e.getBoundingClientRect().height})) }))()`;
    await writeFile(join(evidence, "default-geometry.json"), JSON.stringify(await page.evaluate(geometryScript), null, 2));
    await page.screenshot({ path: join(evidence, "default-workspace.png") });

    // Exercise the browser's actual image decode error, not a fake IPC answer.
    await page.evaluate(`document.querySelector(${JSON.stringify(textIcon)}).src = "data:image/png;base64,broken"`);
    await expect(page.locator('[data-testid="pane-left"] [aria-label="alpha.txt"] svg.row__icon')).toBeVisible();

    await page.keyboard.press("Control+P");
    await page.keyboard.type("Open Settings");
    await expect(page.locator('.shell-overlay__row--active', { hasText: "Open Settings" })).toBeVisible();
    await page.keyboard.press("Enter");
    await expect(page.locator('[data-testid="appearance-icon-size-list"]')).toBeVisible();
    await writeFile(join(evidence, "settings-geometry.json"), JSON.stringify(await page.evaluate(geometryScript), null, 2));
    await page.screenshot({ path: join(evidence, "default-settings.png") });
    await page.locator('[data-testid="appearance-density-comfortable"]').click();
    await expect(async () => expect(await page.getAttribute("html", "data-density")).toBe("comfortable")).toPass({ timeout: 15_000 });
    await page.keyboard.press("Escape");
    await page.screenshot({ path: join(evidence, "comfortable-workspace.png") });
    await page.keyboard.press("Control+P");
    await page.keyboard.type("Open Settings");
    await expect(page.locator('.shell-overlay__row--active', { hasText: "Open Settings" })).toBeVisible();
    await page.keyboard.press("Enter");
    await page.locator('[data-testid="appearance-density-compact"]').click();
    await expect(async () => expect(await page.getAttribute("html", "data-density")).toBe("compact")).toPass({ timeout: 15_000 });
    const rowsBefore = await page.evaluate(`JSON.stringify([...document.querySelectorAll('[data-testid="pane-left"] .row')].map(e => [e.getAttribute('aria-label'), e.className, e.getBoundingClientRect().height]))`);
    // The bridge sends untrusted keys: explicit focus, then app-owned arrow handling.
    await expect(page.locator('[data-testid="appearance-icon-size-list"]')).toHaveAttribute("tabindex", "0");
    await page.evaluate(`document.querySelector('[data-testid="appearance-icon-size-list"]').focus()`);
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(async () => expect(await page.getAttribute("html", "data-icon-size")).toBe("large")).toPass({ timeout: 15_000 });
    const rowsAfter = await page.evaluate(`JSON.stringify([...document.querySelectorAll('[data-testid="pane-left"] .row')].map(e => [e.getAttribute('aria-label'), e.className, e.getBoundingClientRect().height]))`);
    expect(rowsAfter).toBe(rowsBefore);
    expect(await readFile(desktop.fixture.settingsFile, "utf8")).toContain('icon_size = "large"');
    // Expected geometry comes from the tokens, not a literal: the approved
    // 27/33/39px grid moved these numbers once already (VISUAL-CONTRACT.md,
    // September 6 2026) and a hard-coded 18 would have gone stale silently.
    expect(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--row-height').trim()`)).toBe(`${rowHeightPx("compact")}px`);
    const heights = await page.evaluate(`Array.from(document.querySelectorAll('[data-testid="pane-left"] .row__icon'), e => e.getBoundingClientRect().height)`);
    expect(heights.length).toBeGreaterThan(0);
    for (const height of heights) expect(height).toBe(clampedIconPx("large", "compact"));
    // The larger picture is loaded anew; until then the row shows the bundled icon.
    await expect.poll(() => page.evaluate(`document.querySelector(${JSON.stringify(pictureIcon)})?.naturalWidth ?? 0`)).toBeGreaterThan(0);
    expect(await page.evaluate(`document.querySelector('[data-testid="pane-left"] [aria-label="alpha.txt"] svg.row__icon').getBoundingClientRect().height`)).toBe(clampedIconPx("large", "compact"));
    await page.keyboard.press("Escape");
    await page.screenshot({ path: join(evidence, "compact-large-icons.png") });
  });
});
