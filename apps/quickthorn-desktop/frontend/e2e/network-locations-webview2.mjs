/** Windows regression for stale Network rows and edit focus after saving a shortcut. */
import { execFile, spawn } from "node:child_process";
import { rm } from "node:fs/promises";
import { createServer } from "node:net";
import { join } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { promisify } from "node:util";
import { chromium, expect } from "@playwright/test";
import { createSmokeFixture } from "./helpers/fixture.ts";

const binary = process.env.QUICKTHORN_DESKTOP_BIN;
if (process.platform !== "win32" || !binary)
  throw new Error("Run on Windows with QUICKTHORN_DESKTOP_BIN set.");
const { root, isolation, settingsFile } = await createSmokeFixture();
let desktop;
let browser;
try {
  const listener = createServer();
  await new Promise((resolve, reject) =>
    listener.once("error", reject).listen(0, "127.0.0.1", resolve),
  );
  const { port } = listener.address();
  await new Promise((resolve) => listener.close(resolve));

  const env = {
    ...process.env,
    QUICKTHORN_SETTINGS_FILE: settingsFile,
    QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
    QUICKTHORN_KEYMAP_FILE: join(isolation, "keymap.toml"),
    QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
    QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
    QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
    WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  };
  delete env.QUICKTHORN_UI_AUTORUN;
  desktop = spawn(binary, [root], { windowsHide: true, stdio: "ignore", env });
  let launchError;
  desktop.once("error", (error) => {
    launchError = error;
  });
  const deadline = Date.now() + 30_000;
  let attachError;
  while (!browser && Date.now() < deadline) {
    if (launchError) throw launchError;
    if (desktop.exitCode != null)
      throw new Error(`Quickthorn exited with code ${desktop.exitCode}`);
    try {
      browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`, {
        timeout: 1000,
      });
    } catch (error) {
      attachError = error;
      await wait(250);
    }
  }
  if (!browser)
    throw new Error("WebView2 did not publish its debugging endpoint", {
      cause: attachError,
    });
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? (await context.waitForEvent("page"));
  const keyboard = page.keyboard;
  const by = (id) => page.getByTestId(id);
  await expect(by("pane-left-rows")).toBeVisible();

  const field = by("network-location-address");
  const saveButton = by("network-location-save-only");
  const editor = by("add-network-location-overlay");
  const manager = by("connections-overlay");
  const openMenu = async () => {
    await keyboard.press("Alt+F2");
    await expect(by("locations-overlay")).toBeVisible();
  };
  await by("toolbar-hotlist-go").click();
  await expect(by("favorites-picker")).toBeVisible();
  await keyboard.press("Escape");
  await expect(by("favorites-picker")).toBeHidden();
  await openMenu();
  const footer = by("locations-overlay").locator(".locations-menu__footer");
  await expect(footer.locator("button")).toHaveText(["Browse network", "Connect…"]);
  const bounds = await footer.boundingBox();
  const browse = await by("switcher-browse-network").boundingBox();
  const connect = await by("add-network-location-action").boundingBox();
  expect(browse.x - bounds.x).toBeLessThan(20);
  expect(bounds.x + bounds.width - connect.x - connect.width).toBeLessThan(20);
  expect(Math.abs(browse.y - connect.y)).toBeLessThan(2);
  await expect(by("locations-overlay").locator(
    '[data-testid="switcher-open-trash"] + [data-testid="switcher-manage-saved"]',
  )).toHaveText("Manage saved locations");
  await by("switcher-manage-saved").click();
  await expect(manager).toBeVisible();
  await by("connections-close").click();
  await expect(manager).toBeHidden();
  console.log("OK Toolbar Favorites, Manage below Trash, and two links at opposite ends");
  await openMenu();
  await by("switcher-browse-network").click();
  await expect(by("catalogue-right")).toBeVisible();
  await expect(by("pane-left-rows")).toBeVisible();
  const network = by("catalogue-right");
  await expect(network).toHaveClass(/net-panel/);
  await expect
    .poll(() => network.evaluate((el) => el.matches(":focus-within")))
    .toBe(true);
  await by("catalogue-filter").fill("no matching folder");
  await by("catalogue-clear-filter").click();
  await expect(network).toBeFocused();
  await keyboard.press("Escape");
  await expect(by("pane-right-rows")).toBeVisible();
  await openMenu();
  await by("switcher-browse-network").click();
  await expect(network).toBeVisible();
  console.log(
    "OK Network opens on the right, retains focus and goes back with Escape",
  );
  await by("catalogue-connect").click();
  await expect(field).toBeFocused();
  await field.fill("studio.invalid");
  await expect(editor.locator(".net-choice")).toHaveCount(2);
  await field.fill("sftp://studio.invalid");
  await expect(by("network-location-port")).toHaveValue("22");
  await expect(by("network-location-username")).toBeVisible();
  // Save only. Never open a remote share or send credentials.
  await field.fill("\\\\studio.invalid\\Archive");
  await expect(by("network-location-username")).toHaveCount(0);
  await expect(by("network-location-connect")).toHaveText("Open Windows share");
  const rect = await editor.boundingBox();
  const pane = await page.locator('.pane[data-side="right"]').boundingBox();
  if (Math.abs(rect.x - pane.x) > 2 || Math.abs(rect.width - pane.width) > 2)
    throw new Error("Sheet position mismatch");
  console.log(
    "OK Choice, SFTP and Windows share fields, sheet fits right pane",
  );
  await saveButton.click();
  const name = by("network-location-nickname");
  await name.fill("Test archive");
  await keyboard.press("Enter");
  await expect(
    editor.locator(".add-network-location-overlay__announcement"),
  ).toContainText("Saved");
  await by("network-location-close").click();
  console.log("OK Save only");
  await expect(
    by("catalogue-right").getByText("Test archive", { exact: true }),
  ).toBeVisible();
  await by("catalogue-right").getByText("Manage", { exact: true }).click();
  await expect(manager).toBeVisible();
  await expect(by("connections-row-Test archive")).toBeVisible();
  const startup = by("connections-auto-reconnect");
  await expect(startup).not.toBeChecked();
  await startup.click();
  await expect(startup).toBeChecked();
  await by("connections-close").click();
  await by("catalogue-right").getByText("Manage", { exact: true }).click();
  await expect(startup).toBeChecked();
  await startup.click();
  await expect(startup).not.toBeChecked();
  console.log(
    "OK Startup preference is independent and survives reopening the manager",
  );
  await by("connections-detail-edit").click();
  await expect(name).toBeFocused();
  await name.fill("New archive");
  await keyboard.press("Enter");
  await expect(
    editor.locator(".add-network-location-overlay__announcement"),
  ).toContainText("Saved");
  await by("network-location-close").click();
  await expect(
    by("catalogue-right").getByText("New archive", { exact: true }),
  ).toBeVisible();
  console.log("OK Edited exact shortcut");
  await openMenu();
  await by("locations-overlay")
    .getByLabel("Filter locations")
    .fill("\\\\studio.invalid\\Archive");
  await expect(
    by("locations-overlay").getByText("New archive", { exact: true }),
  ).toBeVisible();
  await by("locations-overlay")
    .getByRole("button", { name: "Manage New archive" })
    .click();
  await expect(by("connections-row-New archive")).toBeVisible();
  await by("connections-delete-New archive").click();
  await expect(by("connections-delete-confirm")).toBeVisible();
  await keyboard.press("Escape");
  await expect(by("connections-delete-confirm")).toBeHidden();
  await expect(manager).toBeVisible();
  await by("connections-delete-New archive").click();
  await by("connections-delete-confirm-btn").click();
  await expect(by("connections-row-New archive")).toHaveCount(0);
  await by("connections-close").click();
  await expect(
    by("catalogue-right").getByText("New archive", { exact: true }),
  ).toHaveCount(0);
  console.log(
    "OK Reopen from Locations, Escape cancels Forget, confirmed Forget removes only the shortcut",
  );
} finally {
  await browser?.close().catch(() => undefined);
  if (desktop?.pid && desktop.exitCode == null) {
    await promisify(execFile)(
      "taskkill.exe",
      ["/PID", String(desktop.pid), "/T", "/F"],
      {
        windowsHide: true,
      },
    ).catch(() => {
      desktop.kill();
    });
  }
  await rm(isolation, {
    recursive: true,
    force: true,
    maxRetries: 8,
    retryDelay: 250,
  });
}
