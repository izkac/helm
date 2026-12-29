/**
 * The permanent-delete chord raises a prompt, and dismissing it deletes
 * nothing — driven against the real WebKitGTK webview.
 *
 * Spec: openspec/changes/phase-7-ii-config-ui — `shell-acceptance`'s
 * "Playwright covers the paths that were broken", third of the three.
 * `Shift+Delete` did *nothing at all* in the window before this slice: core
 * refused it for want of confirmation (`ApiErrorKind::ConfirmationRequired`,
 * with `[safety] confirm_permanent_delete` at its default of `true`) and the
 * shell had nowhere to put the refusal, so the keypress vanished.
 *
 * The three claims, and what each rules out:
 *
 *   1. the chord raises a prompt — rules out the dead-chord defect itself;
 *   2. the prompt names a target that really exists on disk — rules out a
 *      prompt that appears but describes nothing (a destructive dialog that
 *      cannot say what it would delete has no business asking);
 *   3. after dismissal every fixture file is still there — rules out the
 *      opposite defect, a "confirmation" that deletes first and asks after.
 *
 * The fixture's `settings.toml` (`e2e/helpers/fixture.ts`) writes no
 * `[safety]` section at all, so this runs against core's own default rather
 * than a value the test pinned to make itself pass. Turn that default off and
 * claim 1 fails, which is what makes it a real assertion — demonstrated
 * during task 8.3 by writing `confirm_permanent_delete = false` into the
 * fixture and watching this spec go red for exactly that reason.
 *
 * ## Harness limit this spec works within (do not "fix" it back)
 *
 * **Esc cannot dismiss the prompt.** `@srsholmes/tauri-playwright` dispatches
 * synthetic `KeyboardEvent`s; an untrusted event never triggers a native
 * *default action*, and a `<dialog>`'s Esc → `cancel` → `close` is exactly
 * such an action (`ConfirmDeletePrompt.tsx` deliberately relies on the
 * browser's own cancel rather than an Esc handler of its own). Dismissal here
 * therefore clicks the prompt's Cancel button, whose `onClick` is app JS —
 * the same `answer(false)` → `close()` → `onDismiss` path Esc reaches, and it
 * dispatches nothing either. See `config-ui-keyboard.spec.ts`'s header for
 * the full account of this harness property.
 *
 * One test per file, like `smoke.spec.ts` and `config-ui-keyboard.spec.ts`:
 * the desktop and its `/tmp/quickthorn-playwright.sock` are per-file state.
 */
import { access, constants } from "node:fs/promises";
import { join } from "node:path";

import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  desktop = await startDesktop(ATTACH_TIMEOUT_MS);
});

test.afterAll(async () => {
  if (desktop) {
    await stopDesktop(desktop.process);
    desktop = undefined;
  }
});

async function exists(path: string): Promise<boolean> {
  try {
    await access(path, constants.F_OK);
    return true;
  } catch {
    return false;
  }
}

test.describe("Config UI permanent-delete confirmation", () => {
  test.use({ mode: "tauri" });

  test("Shift+Delete prompts, and dismissing it leaves every target in place", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const fixture = desktop.fixture;
    // 60s, not the 30s the older specs use: on a loaded machine WebKitGTK
    // takes 11-15s just to create the window (measured), and a budget that
    // close to the observed time turns a slow box into a red suite.
    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 60_000 },
    );

    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        `run: cd apps/quickthorn-desktop/frontend && npm ci && npm run build`,
    ).toBe(false);

    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    // Rows, not just the pane: the chord resolves against the cursor, and a
    // pane that has not listed anything yet would have nothing to name.
    await expect(
      page.getByTestId("pane-left-rows").locator(".row").first(),
      "left pane has no rows — the chord would have no target to name",
    ).toBeVisible({ timeout: 30_000 });

    // Measured from the fixture, not typed here: every file must be present
    // before the chord, so "still there afterwards" means something.
    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} is missing before the chord`,
      ).toBe(true);
    }

    // A freshly opened tab has NO cursor — `ListWindowResult.cursor_index` is
    // `Option<u64>` and comes back absent until something moves it, so no row
    // carries `.row--cursor` and `chosen_paths()` would resolve to nothing.
    // One real chord (`Down` → `cursor.down`) puts the cursor on a row, which
    // is also what gives the assertions below a target to name.
    const cursorRow = page.locator('[data-testid="pane-left-rows"] .row--cursor');
    await page.keyboard.press("ArrowDown");
    await expect(
      cursorRow,
      "no row carries the cursor after Down — the delete chord would resolve to nothing",
    ).toBeVisible({ timeout: 15_000 });
    const cursorName = (await cursorRow.getAttribute("aria-label")) ?? "";
    expect(cursorName, "could not read the cursor row's name").not.toBe("");
    expect(
      await exists(join(fixture.root, cursorName)),
      `the cursor sits on "${cursorName}", which is not a fixture file`,
    ).toBe(true);

    await page.keyboard.press("Shift+Delete");

    const prompt = page.locator('[data-testid="confirm-delete-prompt"]');
    await expect(
      prompt,
      "Shift+Delete raised no confirmation prompt — the chord did nothing, which is the " +
        "defect this slice closed",
    ).toBeVisible({ timeout: 15_000 });

    const target = (await page.textContent('[data-testid="confirm-delete-target"]')) ?? "";
    expect(target, "the prompt named nothing").not.toBe("");
    expect(
      target,
      `the prompt named "${target}", which is not under the fixture root ${fixture.root}`,
    ).toContain(fixture.root);
    expect(
      target,
      `the prompt named "${target}" but the cursor is on "${cursorName}" — a destructive ` +
        `prompt must name what would actually be deleted`,
    ).toContain(cursorName);
    expect(
      await exists(target),
      `the prompt named "${target}", which is not on disk`,
    ).toBe(true);

    // Esc is a native dialog cancel and cannot be synthesised (see header);
    // Cancel is the same dismissal path and dispatches nothing either.
    await page.click('[data-testid="confirm-delete-cancel"]');
    await expect(prompt, "the prompt did not close after Cancel").toHaveCount(0, {
      timeout: 10_000,
    });

    expect(
      await exists(target),
      `"${target}" was deleted even though the prompt was dismissed`,
    ).toBe(true);
    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} disappeared after a dismissed permanent delete`,
      ).toBe(true);
    }
  });
});
