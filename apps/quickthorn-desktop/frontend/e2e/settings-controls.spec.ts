import { rm } from "node:fs/promises";
import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture } from "./helpers/fixture.ts";
import { waitForMainWindow } from "./helpers/operations.ts";

test.use({ mode: "tauri" });
let desktop: RunningDesktop;
test.beforeAll(async () => {
  // Developer Storage reads the platform data folder separately from settings.toml.
  const fixture = await createSmokeFixture();
  desktop = await startDesktopWithFixture(fixture, 45_000, {
    XDG_DATA_HOME: fixture.isolation,
    ...(process.platform === "win32" && { LOCALAPPDATA: fixture.isolation }),
    ...(process.platform === "darwin" && { HOME: fixture.isolation }),
  });
});
test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    await rm(desktop.fixture.isolation, { recursive: true, force: true });
  }
});

test("Linux Settings controls keep the label gap and paint both checkbox states", async ({ tauriPage }) => {
  const page = await waitForMainWindow(tauriPage);
  await page.keyboard.press("Control+,");
  await page.getByTestId("settings-section-tab-keymap").click();
  await expect(page.locator("#filename-search-mode")).toBeVisible();
  const spacing = await page.evaluate(`(() => {
    const field = document.querySelector("#filename-search-mode");
    const text = document.createRange();
    text.selectNodeContents(field.labels[0].firstChild);
    const label = text.getBoundingClientRect();
    const box = field.getBoundingClientRect();
    return {
      gap: box.top >= label.bottom ? box.top - label.bottom : box.left - label.right,
      arrowSpace: parseFloat(getComputedStyle(field).paddingRight),
      helpGap: field.closest("label").nextElementSibling.getBoundingClientRect().top - box.bottom,
    };
  })()`) as Record<string, number>;
  expect(spacing.gap).toBeGreaterThanOrEqual(8);
  expect(spacing.arrowSpace).toBeGreaterThanOrEqual(30);
  expect(spacing.helpGap).toBeGreaterThanOrEqual(4);

  await page.getByTestId("settings-section-tab-managed").click();
  const selector = '.storage-editor > label > input[type="checkbox"]';
  const organize = page.locator(selector).first();
  await expect(organize).toBeVisible();
  const paint = () => page.evaluate(`(() => {
    const box = document.querySelector(${JSON.stringify(selector)});
    return { appearance: getComputedStyle(box).appearance, fill: getComputedStyle(box).backgroundColor };
  })()`) as Promise<{ appearance: string; fill: string }>;
  const before = await paint();
  await organize.click();
  const after = await paint();
  await organize.click();
  expect(before.appearance).toBe("none");
  expect(before.fill).not.toBe(after.fill);
});
