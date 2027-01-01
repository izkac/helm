import { defineConfig } from "@playwright/test";

/**
 * Playwright config for quickthorn-desktop e2e (Tauri / WebKitGTK attach mode).
 *
 * The suite starts `quickthorn-desktop --features e2e-testing` itself and attaches
 * via `@srsholmes/tauri-playwright` to `/tmp/quickthorn-playwright.sock`.
 * Chromium is still installed for the Playwright test runner host process;
 * the assertions run against the real native webview, not Chromium.
 */
export default defineConfig({
  testDir: ".",
  testMatch: /.*\.spec\.ts/,
  // These take screenshots of one design step and compare them with its
  // reference pictures. They are records for a person to look at, not checks
  // of today's app. Set QUICKTHORN_E2E_EVIDENCE=1 to run them.
  testIgnore:
    process.env.QUICKTHORN_E2E_EVIDENCE === "1"
      ? []
      : [/visual-[^/]*\.spec\.ts/, /identity-screenshots\.spec\.ts/, /operations-visual\.spec\.ts/],
  fullyParallel: false,
  workers: 1,
  retries: 0,
  timeout: 90_000,
  expect: {
    timeout: 15_000,
  },
  reporter: [["list"]],
  // No webServer — the smoke launches the Tauri binary in beforeAll.
  projects: [
    {
      name: "tauri",
      use: {
        // @srsholmes/tauri-playwright project option
        mode: "tauri",
      },
    },
  ],
});
