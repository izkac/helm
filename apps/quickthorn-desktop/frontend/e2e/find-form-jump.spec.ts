/**
 * Alt+F7 find dialog: form → results → jump, on the redesigned dialog.
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find` ("Panel opens
 * with prefilled root", "Enter jumps to the hit", "Jump is addressed by hit
 * identity") and `find-files` ("Jump does not end the search").
 *
 * Drives the packaged WebKitGTK webview the same way as the other native
 * find specs: `startDesktopWithFixture` / `stopDesktop`, the shared
 * `FindDriver` (helpers/find.ts) and core's own answers through the same
 * `run_query` bridge the webview uses. Every expected value comes from the
 * generated fixture (TXT_UNDER_ROOT), never from a typed number.
 *
 * ## Harness limits
 *
 * **Escape cannot hide the dialog through a synthetic key.** The dialog hides
 * (it never cancels) on Escape, the header X, the footer Close and a repeated
 * Alt+F7. Escape reaches the native dialog's cancel, which a synthetic key
 * event does not trigger under WebKitGTK; `FindDriver.hide("escape")` records
 * that as a `harness-limit` annotation and falls back to Alt+F7, the
 * dialog's own key handler. Escape itself is proven by the Windows drive
 * (`design/workspace-refresh/evidence/workspace-find-redesign/native-acceptance/
 * drive-find-lifecycle.cjs`).
 *
 * The footer Close button keeps `data-testid="find-cancel"` for a unit test
 * written when it cancelled; it HIDES now, and this spec asserts the search
 * is still alive afterwards.
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 */
import { basename } from "node:path/posix";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  attachMainWindow,
  createFindFixture,
  FindDriver,
  TXT_UNDER_ROOT,
  type FindFixture,
} from "./helpers/find.ts";
import { expect, test } from "./fixtures.ts";

let desktop: RunningDesktop | undefined;
let fixture: FindFixture;

test.beforeAll(async () => {
  fixture = await createFindFixture();
  desktop = await startDesktopWithFixture(fixture, ATTACH_TIMEOUT_MS);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

/** A core hit path as `/`-separated text. */
const slashed = (path: string) => path.replace(/\\/g, "/");

test.describe("desktop find form → results → jump", () => {
  test.use({ mode: "tauri" });

  test("Alt+F7 opens find, Search lists hits, Jump lands the pane cursor on the highlighted hit", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const page = find.page;
    const launch = await find.launchPath();

    await test.step("1: Alt+F7 opens the dialog on Search with the pane folder as the root", async () => {
      await page.keyboard.press("Alt+F7");
      await expect(find.tid("find-overlay"), "Alt+F7 did not open the find dialog").toBeVisible({ timeout: 15_000 });
      await expect(find.tid("find-tab-search")).toHaveAttribute("aria-selected", "true");
      await expect(find.tid("find-root-input")).toBeVisible({ timeout: 10_000 });
      expect(await find.tid("find-root-input").inputValue(), "the Search in field starts on the active pane's folder").toBe(
        launch,
      );
      expect(await find.footer(), "nothing has run yet: an idle label, never a 0-hit result").toMatch(/^Ready/);
    });

    await test.step("2: Search lists every fixture file and core agrees", async () => {
      await find.tid("find-name-input").fill("*.txt");
      await find.tid("find-start").click();
      await expect(find.tid("find-results"), "Search never rendered a results list").toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await find.waitIdle();
      const footer = await find.footer();
      expect(footer.toLowerCase(), `a finished search must not read as failed: "${footer}"`).not.toContain("failed");
      const status = await find.status();
      expect(status.outcome, "the walk ran to its end").toBe("exhausted");
      expect(status.total, "every .txt file under the launch folder").toBe(TXT_UNDER_ROOT.length);
      const hits = (await find.hits()).map(slashed);
      for (const relative of TXT_UNDER_ROOT) {
        expect(
          hits.some((path) => path.endsWith(`/${relative}`)),
          `${relative} is a hit`,
        ).toBe(true);
      }
      expect(await find.rowCount(), "one row per hit on screen").toBe(status.total);
    });

    let searchSession = 0;
    await test.step("3: Jump lands the pane cursor on the highlighted hit (addressed by hit id)", async () => {
      searchSession = (await find.status()).session;
      const hits = (await find.hits()).map(slashed);
      // Highlight a hit that is not the first, so a Jump that always takes hit 0 fails.
      const target = find.tid("find-hit-2");
      await expect(target).toBeVisible({ timeout: 10_000 });
      await target.click();
      await expect(target).toHaveAttribute("aria-selected", "true");
      const leaf = ((await page.locator('[data-testid="find-hit-2"] .find-overlay__hit-name').textContent()) ?? "").trim();
      expect(leaf.length, "the highlighted row shows its name").toBeGreaterThan(0);
      const hitPath = hits.find((path) => basename(path) === leaf);
      expect(hitPath, `"${leaf}" is one of core's hits`).toBeDefined();

      await find.tid("find-jump").click();
      await expect(find.tid("find-overlay"), "the dialog did not hide after Jump").toHaveCount(0, { timeout: 15_000 });

      const cursorRow = page.locator(
        '[data-testid="pane-left-rows"] .row--cursor, [data-testid="pane-right-rows"] .row--cursor',
      );
      await expect(cursorRow, "no pane cursor after Jump").toBeVisible({ timeout: 15_000 });
      expect(((await cursorRow.getAttribute("aria-label")) ?? "").trim(), "the cursor is on the highlighted hit").toBe(leaf);

      // Domain: the active pane now shows the hit's folder, as a directory.
      const active = await find.activeSide();
      const chrome = await find.chrome(await find.tabOf(active));
      expect(chrome.listing_kind, "Jump leaves a directory listing, not fed results").toBe("directory");
      expect(slashed(chrome.path), "the pane is in the hit's folder").toBe(slashed(hitPath!).replace(/\/[^/]+$/, ""));
    });

    await test.step("4: Jump is not a cancel — the search is still there when the dialog comes back", async () => {
      const status = await find.status();
      expect(status.session, "the same search").toBe(searchSession);
      expect(status.total).toBe(TXT_UNDER_ROOT.length);
      await find.open();
      await expect(find.tid("find-results")).toBeVisible({ timeout: 10_000 });
      expect(await find.rowCount(), "the results are still listed").toBe(TXT_UNDER_ROOT.length);
      expect(await find.footer()).toMatch(/^Complete/);
      // The footer Close hides; it does not end the search (test id kept from when it cancelled).
      await find.hide("footer");
      expect((await find.status()).session, "Close hid the dialog without cancelling").toBe(searchSession);
      expect(await find.background(), "the hidden search shows in the statusbar").toMatch(/Find: Complete/);
    });
  });
});
