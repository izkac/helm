import { readFile, rm } from "node:fs/promises";
import { expect, test } from "./fixtures.ts";
import { startDesktop, stopDesktop } from "./helpers/app.ts";
import { nativeDragInput, nativeKeyInput } from "./helpers/nativeInput.ts";
import { waitForMainWindow } from "./helpers/operations.ts";

test.use({ mode: "tauri" });

test.skip(process.platform !== "linux" || !process.env.DISPLAY, "Requires Linux X11 input");

let desktop: Awaited<ReturnType<typeof startDesktop>>;
test.beforeAll(async () => { desktop = await startDesktop(); });
test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    await rm(desktop.fixture.isolation, { recursive: true, force: true });
  }
});

test("the Linux option popup follows the theme and commits only confirmed choices", async ({ tauriPage }) => {
  const page = await waitForMainWindow(tauriPage);
  await page.keyboard.press("Control+,");
  await page.getByTestId("settings-section-tab-keymap").click();
  const field = "#filename-search-mode";
  const menu = page.locator(".select-menu");
  const value = () => page.evaluate(`document.querySelector("${field}").value`);
  const click = async (selector: string) => {
    const target = await page.evaluate(`(() => {
      const rect = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
      return [rect.x + rect.width / 2, rect.y + rect.height / 2].map(Math.round);
    })()`);
    await nativeDragInput({ phase: "click", target, scale: 1 });
  };
  await expect.poll(value).toBe("typing");
  await click(field);
  await expect(menu).toBeVisible({ timeout: 3000 });
  await expect(menu).not.toContainText("Loading");
  await expect(menu.locator('[aria-selected="true"]')).toContainText("Plain typing");
  await nativeKeyInput({ key: "Down" });
  await nativeKeyInput({ key: "Escape" });
  await expect.poll(() => menu.count()).toBe(0);
  await expect(page.locator(field)).toBeFocused();
  expect(await value()).toBe("typing");

  await nativeKeyInput({ key: "space" });
  await expect(menu).toBeVisible();
  await nativeKeyInput({ key: "Down" });
  await nativeKeyInput({ key: "Return" });
  await expect.poll(value).toBe("ctrl_alt");
  const saved = () => readFile(desktop.fixture.settingsFile, "utf8");
  await expect.poll(saved).toContain('quick_search = "ctrl_alt"');
  await click(field);
  await expect(menu).toBeVisible();
  await click('.select-menu [role="option"]:last-child');
  await expect.poll(saved).toContain('quick_search = "off"');
  await expect.poll(() => menu.count()).toBe(0);
});
