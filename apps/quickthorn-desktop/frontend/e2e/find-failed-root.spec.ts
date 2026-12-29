/**
 * Find dialog failure state on a bad root — Failed ≠ "0 hits" — on the
 * redesigned dialog, including how a failed search survives hide/reopen and
 * how the next search replaces it.
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find` ("Failure is
 * not an empty result", background status while the dialog is hidden) and
 * `find-files` (a failed root fails the search, with its cause).
 *
 * Domain outcomes are read from core (`FindStatus.outcome` / `failure` /
 * `total`) beside what the dialog and the statusbar say. The fixture and the
 * expected hit count of the recovery step come from helpers/find.ts.
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 */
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

test.describe("desktop find failed-root honesty", () => {
  test.use({ mode: "tauri" });

  test("bad root shows Failed, not zero hits; hiding keeps it; the next search replaces it", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const launch = await find.launchPath();

    const badRoot = "/quickthorn-find-no-such-root-xyzzy";
    let failedSession = 0;

    await test.step("a bad root ends Failed in the dialog and in core", async () => {
      await find.open();
      await find.tid("find-root-input").fill(badRoot);
      await find.tid("find-name-input").fill("*.txt");
      await find.tid("find-start").click();
      await find.waitFooter(/^Failed/);

      const footerText = await find.footer();
      expect(footerText, `the Failed footer collapsed into a zero-hits message: "${footerText}"`).not.toMatch(
        /^(Complete|No matches)/i,
      );

      const status = await find.status();
      expect(status.outcome, "core says the search failed").toBe("failed");
      expect(status.failure, "and why").toBeTruthy();
      expect(status.total, "a failed search has no hits to show").toBe(0);
      failedSession = status.session;

      // The error alert names the failure; it never reads as an empty success.
      await expect(find.tid("find-error")).toBeVisible({ timeout: 10_000 });
      const errText = await find.text("find-error");
      expect(errText.toLowerCase()).toContain("failed");
      expect(errText).not.toBe("0 hits");
      await expect(find.tid("find-feed"), "there is nothing to show in a pane").toBeDisabled();
    });

    await test.step("hiding the dialog keeps the failure visible in the statusbar", async () => {
      await find.hide("x");
      const line = await find.waitBackground(/Find: Failed/);
      expect(line, "the background status says Failed, not a count").not.toMatch(/Complete|No matches/);
      expect(await find.count("find-background-stop"), "nothing is running, so there is no Stop").toBe(0);
      expect((await find.status()).session, "hiding did not replace the search").toBe(failedSession);
      await find.reopen();
      expect(await find.footer()).toMatch(/^Failed/);
      await expect(find.tid("find-error")).toBeVisible();
    });

    await test.step("fixing the root and searching again replaces the failure with real hits", async () => {
      await find.tid("find-root-input").fill(launch);
      await find.tid("find-start").click();
      await find.waitFooter(/^Complete/);
      const status = await find.status();
      expect(status.session, "a new search").not.toBe(failedSession);
      expect(status.outcome).toBe("exhausted");
      expect(status.total, "every .txt file under the launch folder").toBe(TXT_UNDER_ROOT.length);
      await expect(find.tid("find-error"), "the failure is gone").toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-feed")).toBeEnabled();
    });
  });
});
