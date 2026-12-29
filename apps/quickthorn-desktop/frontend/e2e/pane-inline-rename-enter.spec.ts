/**
 * Native proof for pane-inline-rename task 3.3 — **Enter inside the inline
 * rename editor renames; it does not launch**.
 *
 * `pane-item-activation` made Enter activate the row under the cursor, and its
 * launcher fixtures write a marker file for a runnable target. This spec reuses
 * that exact marker mechanism (no second one is invented) and asserts the two
 * halves of the contract against the same harmless executable:
 *
 * 1. pressing Enter *inside* the rename editor renames the file and produces
 *    **no** launch marker; and
 * 2. pressing Enter on the renamed row *outside* the editor launches it and
 *    produces the marker — so "no marker" is a real absence, not a fixture
 *    that could never fire.
 *
 * Spec: `inline-rename` — "Enter SHALL submit at most one rename and SHALL NOT
 * activate a file"; acceptance plan §4 — "a rename of a runnable file followed
 * by Enter must rename only, with no launch marker produced".
 */
import { chmod, mkdir, mkdtemp, readFile, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { waitForMainWindow } from "./helpers/operations.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const SCREENSHOT_DIR = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/pane-inline-rename/", import.meta.url),
);

interface EnterFixture extends SmokeFixture {
  executable: string;
  renamed: string;
  marker: string;
}

let desktop: RunningDesktop | undefined;
let fixture: EnterFixture | undefined;
let page: import("@playwright/test").Page | undefined;

function requireLinuxDisplay(): void {
  if (process.platform !== "linux" || !process.env.DISPLAY) {
    throw new Error("Native Enter-ownership tests require Linux/X11 and DISPLAY");
  }
}

async function createEnterFixture(): Promise<EnterFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-rename-enter-"));
  const root = join(isolation, "listing");
  await mkdir(root);
  const executable = "run-once.sh";
  const renamed = "renamed-once.sh";
  const marker = join(isolation, "launch-marker.log");
  const path = join(root, executable);
  // The launcher fixture style of `apps/quickthorn-cli/tests/file_activate_product.rs`
  // and `pane-item-activation.spec.ts`: the target appends a line when it runs.
  await writeFile(path, `#!/bin/sh\nprintf 'launched\\n' >>'${marker}'\n`, "utf8");
  await chmod(path, 0o755);
  await writeFile(join(root, "zzz-not-runnable.txt"), "peer\n", "utf8");
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  return { root, entryNames: [executable, "zzz-not-runnable.txt"], isolation, settingsFile, executable, renamed, marker };
}

async function exists(name: string): Promise<boolean> {
  try {
    await stat(join(fixture!.root, name));
    return true;
  } catch {
    return false;
  }
}

async function markerLines(): Promise<string[]> {
  try {
    return (await readFile(fixture!.marker, "utf8")).split("\n").map((line) => line.trim()).filter(Boolean);
  } catch {
    return [];
  }
}

function rowSelector(name: string): string {
  return `[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify(name)}]`;
}

async function clickRow(name: string): Promise<void> {
  await page!.evaluate(`(() => {
    const row = document.querySelector(${JSON.stringify(rowSelector(name))});
    if (row == null) throw new Error("fixture row is missing: " + ${JSON.stringify(name)});
    const bounds = row.getBoundingClientRect();
    row.dispatchEvent(new MouseEvent("click", {
      bubbles: true, cancelable: true, button: 0, buttons: 1,
      clientX: bounds.left + bounds.width / 2,
      clientY: bounds.top + bounds.height / 2,
      view: window,
    }));
  })()`);
}

test.describe("inline rename Enter ownership native input", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test.beforeAll(async () => {
    requireLinuxDisplay();
    const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
    if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
    fixture = await createEnterFixture();
    desktop = await startDesktopWithFixture(fixture, 45_000, {
      WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    });
    expect(desktop.binary).toBe(selectedBinary);
  });

  test.afterAll(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
  });

  test("Enter in the editor renames a runnable file with no launch marker; Enter on the row still launches it", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop || !fixture) throw new Error("Enter fixture did not start");
    const listing = fixture;
    page = await waitForMainWindow(
      tauriPage as unknown as Parameters<typeof waitForMainWindow>[0],
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await expect(page.locator(rowSelector(listing.executable))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect(await markerLines(), "the marker must not exist before anything ran").toEqual([]);

    // ---- 1. Enter inside the editor renames, and launches nothing --------
    await clickRow(listing.executable);
    await expect(page.locator(rowSelector(listing.executable))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await nativeKeyInput({ key: "F6", shiftKey: true });
    const editor = page.getByTestId("pane-left-inline-rename");
    await expect(editor).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await editor.focus();
    await editor.fill(listing.renamed);
    await nativeKeyInput({ key: "Return" });
    await expect(editor).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(page.locator(rowSelector(listing.renamed))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect
      .poll(async () => exists(listing.renamed), { timeout: ASSERT_TIMEOUT_MS })
      .toBe(true);
    expect(await exists(listing.executable), "the old name is gone from disk").toBe(false);
    expect(
      await markerLines(),
      "Enter in the editor must submit one rename and produce no launch marker",
    ).toEqual([]);
    await mkdir(SCREENSHOT_DIR, { recursive: true });
    await page.screenshot({ path: `${SCREENSHOT_DIR}enter-rename-no-marker.png` });

    // ---- 2. The same executable still launches from Enter on the row -----
    // The absence above is only evidence if this fixture can produce a marker
    // at all. The row is clicked, the editor is NOT opened, and Enter must
    // reach the activation path.
    // The bridge's `waitFor` does not accept the state option; the attribute
    // matcher polls, which is what this needs anyway.
    await expect(page.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", {
      timeout: 30_000,
    });
    await clickRow(listing.renamed);
    await expect(page.locator(rowSelector(listing.renamed))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("pane-left-inline-rename")).toHaveCount(0);
    await nativeKeyInput({ key: "Return" });
    await expect
      .poll(markerLines, { timeout: ASSERT_TIMEOUT_MS })
      .toEqual(["launched"]);
    await page.screenshot({ path: `${SCREENSHOT_DIR}enter-outside-editor-launches.png` });
  });
});
