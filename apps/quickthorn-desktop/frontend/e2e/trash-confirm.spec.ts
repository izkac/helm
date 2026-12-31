import { rowNames } from "./helpers/rowNames.ts";
/**
 * The trash chord (F8 / Delete) raises a confirmation prompt, and accepting
 * it trashes the target — driven against the real WebKitGTK webview.
 *
 * Spec: openspec/changes/confirm-trash-delete/specs/{desktop-config-ui,os-trash}/spec.md
 * — "An unconfirmed trash prompts" / "Accepting the prompt trashes" / the
 * os-trash "Unconfirmed trash is refused by default" / "Confirmed trash
 * proceeds" scenarios.
 *
 * The claims, and what each rules out:
 *
 *   1. the chord raises a prompt naming a target that really exists on disk,
 *      and nothing is trashed before the prompt is answered — rules out a
 *      dead chord and a "confirmation" that acts before it asks;
 *   2. the WHOLE visible prompt text (title, warning, target, and the reason
 *      line core sent) contains no "permanent" substring — a review round
 *      already caught core's ordinary trash refusal leaking permanent-delete
 *      wording into this prompt (`ConfirmationSubject::Trash`'s message used
 *      to read like the permanent-delete one); this assertion pins the real
 *      end-to-end text against that regression. `file.trash`'s reason line
 *      IS rendered here (unlike `file.delete_permanent`'s — see
 *      `keys/confirmDelete.ts`'s `confirmDeleteReasonText`) precisely because
 *      it is the only place a target that fell into ADR-0029's permanent
 *      fallback would be named, so it has to say nothing about permanence in
 *      the ordinary case for this pin to mean anything;
 *   3. accepting the prompt makes the target leave its original location
 *      through the ordinary queued trash job — rules out a confirm button
 *      that closes the dialog without ever re-dispatching the command.
 *
 * The fixture's `settings.toml` (`e2e/helpers/fixture.ts`) writes no
 * `[safety]` section at all, so this runs against core's own
 * `confirm_trash` default (on) rather than a value the test pinned to make
 * itself pass.
 *
 * ## Harness limits this spec works within (do not "fix" them back)
 *
 * See `config-ui-delete.spec.ts`'s header for the full account: synthetic
 * Esc cannot dismiss a native `<dialog>` (untrusted events never trigger a
 * default action), so this spec answers the prompt through the accept
 * button's `onClick`, the same `answer(true)` path Enter reaches. Dismissal
 * (the mirror claim) lives in `trash-confirm-cancel.spec.ts` — one test per
 * file, like `smoke.spec.ts` and `config-ui-keyboard.spec.ts`: the desktop
 * and its `/tmp/quickthorn-playwright.sock` are per-file state.
 */
import { access, constants } from "node:fs/promises";
import { join } from "node:path";

import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;
const ASSERT_TIMEOUT_MS = 20_000;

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

test.describe("Config UI trash confirmation", () => {
  test.use({ mode: "tauri" });

  test("F8 prompts with trash wording naming an existing target, and accepting trashes it", async ({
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
    await expect(
      page.getByTestId("pane-left-rows").locator(".row").first(),
      "left pane has no rows — the chord would have no target to name",
    ).toBeVisible({ timeout: 30_000 });

    // Measured from the fixture, not typed here: every file must be present
    // before the chord, so "still there afterwards" (and "gone after accept")
    // means something.
    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} is missing before the chord`,
      ).toBe(true);
    }

    // A freshly opened tab has no cursor, so one real chord (`Down`) is
    // needed before the trash chord has a target to resolve.
    const cursorRow = page.locator('[data-testid="pane-left-rows"] .row--cursor');
    await page.keyboard.press("ArrowDown");
    await expect(
      cursorRow,
      "no row carries the cursor after Down — the trash chord would resolve to nothing",
    ).toBeVisible({ timeout: 15_000 });
    const cursorName = (await cursorRow.getAttribute("aria-label")) ?? "";
    expect(cursorName, "could not read the cursor row's name").not.toBe("");
    const cursorPath = join(fixture.root, cursorName);
    expect(
      await exists(cursorPath),
      `the cursor sits on "${cursorName}", which is not a fixture file`,
    ).toBe(true);

    await page.keyboard.press("F8");

    const prompt = page.locator('[data-testid="confirm-delete-prompt"]');
    await expect(
      prompt,
      "F8 raised no confirmation prompt — the chord did nothing",
    ).toBeVisible({ timeout: 15_000 });

    // Claim 2: the WHOLE visible prompt — title, warning, hint, target, and
    // the reason line core sent — must not say "permanent" anywhere. Read
    // via the prompt's own textContent, not testid-by-testid, so nothing
    // rendered inside it can hide from the check. The one exception is the
    // separate "Delete permanently" button, which offers exactly that.
    const promptText = ((await page.textContent('[data-testid="confirm-delete-prompt"]')) ?? "")
      .replace("Delete permanently", "");
    expect(promptText.length, "the prompt rendered no text at all").toBeGreaterThan(0);
    expect(
      promptText.toLowerCase(),
      `the trash prompt's text ("${promptText}") mentions "permanent" — an ordinary ` +
        `file.trash refusal must never claim permanence`,
    ).not.toContain("permanent");
    expect(
      promptText,
      `the trash prompt's text ("${promptText}") does not say "Delete to Trash?" — the ` +
        `file.trash-specific wording`,
    ).toContain("Delete to Trash?");

    const target = (await page.textContent('[data-testid="confirm-delete-target"]')) ?? "";
    expect(target, "the prompt named nothing").not.toBe("");
    expect(
      target,
      `the prompt named "${target}", which is not under the fixture root ${fixture.root}`,
    ).toContain(fixture.root);
    expect(
      target,
      `the prompt named "${target}" but the cursor is on "${cursorName}" — a destructive ` +
        `prompt must name what would actually be trashed`,
    ).toContain(cursorName);
    expect(
      await exists(target),
      `the prompt named "${target}", which is not on disk`,
    ).toBe(true);

    // Claim 1's second half: nothing is trashed while the prompt is still
    // open, before it has been answered at all.
    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} disappeared before the trash prompt was answered`,
      ).toBe(true);
    }

    await page.click('[data-testid="confirm-delete-accept"]');
    await expect(prompt, "the prompt did not close after accepting").toHaveCount(0, {
      timeout: 10_000,
    });

    // Claim 3: the target leaves its original location through the ordinary
    // queued trash job. Negation, so `expect.poll`/`toPass` rather than a
    // one-shot check — the job runs asynchronously, and the shim's matchers
    // only poll toward the positive condition (see
    // tauri-playwright-shim-quirks memory).
    await expect(async () => {
      expect(
        await exists(cursorPath),
        `"${cursorPath}" is still on disk after accepting the trash prompt`,
      ).toBe(false);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });

    await expect(async () => {
      const names = await rowNames(page, '[data-testid="pane-left-rows"] .row');
      expect(
        names,
        `the left pane listing still shows "${cursorName}" after it was trashed`,
      ).not.toContain(cursorName);
    }).toPass({ timeout: ASSERT_TIMEOUT_MS });

    // Only the cursor's target was trashed — the other fixture files are
    // untouched.
    for (const name of fixture.entryNames) {
      if (name === cursorName) continue;
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} disappeared even though only "${cursorName}" was chosen`,
      ).toBe(true);
    }
  });
});
