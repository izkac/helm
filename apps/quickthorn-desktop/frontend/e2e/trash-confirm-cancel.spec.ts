/**
 * The trash chord (F8) raises a confirmation prompt, and dismissing it
 * trashes nothing — driven against the real WebKitGTK webview.
 *
 * Spec: openspec/changes/confirm-trash-delete/specs/desktop-config-ui/spec.md
 * — "Dismissing the prompt trashes nothing".
 *
 * Mirrors `trash-confirm.spec.ts`'s accept path with the opposite answer:
 * after Cancel, every fixture file must still exist. This is a separate file
 * rather than a second test in that one — one test per file, like
 * `smoke.spec.ts` and `config-ui-keyboard.spec.ts`: the desktop and its
 * `/tmp/quickthorn-playwright.sock` are per-file state, and this test's fixture
 * needs to still have all its files present at the end, which an accepted
 * trash in an earlier test in the same run would have already broken.
 *
 * ## Harness limit this spec works within (do not "fix" it back)
 *
 * **Esc cannot dismiss the prompt.** `@srsholmes/tauri-playwright` dispatches
 * synthetic `KeyboardEvent`s; an untrusted event never triggers a native
 * *default action*, and a `<dialog>`'s Esc → `cancel` → `close` is exactly
 * such an action. Dismissal here therefore clicks the prompt's Cancel
 * button, whose `onClick` is app JS — the same `answer(false)` → `close()` →
 * `onDismiss` path Esc reaches, and it dispatches nothing either. See
 * `config-ui-delete.spec.ts`'s header for the full account of this harness
 * property.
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

test.describe("Config UI trash confirmation — dismissal", () => {
  test.use({ mode: "tauri" });

  test("F8 prompts, and dismissing it leaves every fixture file in place", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const fixture = desktop.fixture;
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

    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} is missing before the chord`,
      ).toBe(true);
    }

    const cursorRow = page.locator('[data-testid="pane-left-rows"] .row--cursor');
    await page.keyboard.press("ArrowDown");
    await expect(
      cursorRow,
      "no row carries the cursor after Down — the trash chord would resolve to nothing",
    ).toBeVisible({ timeout: 15_000 });
    const cursorName = (await cursorRow.getAttribute("aria-label")) ?? "";
    expect(cursorName, "could not read the cursor row's name").not.toBe("");
    expect(
      await exists(join(fixture.root, cursorName)),
      `the cursor sits on "${cursorName}", which is not a fixture file`,
    ).toBe(true);

    await page.keyboard.press("F8");

    const prompt = page.locator('[data-testid="confirm-delete-prompt"]');
    await expect(
      prompt,
      "F8 raised no confirmation prompt — the chord did nothing",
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
        `prompt must name what would actually be trashed`,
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
      `"${target}" was trashed even though the prompt was dismissed`,
    ).toBe(true);
    for (const name of fixture.entryNames) {
      expect(
        await exists(join(fixture.root, name)),
        `fixture file ${name} disappeared after a dismissed trash`,
      ).toBe(true);
    }

    // The dialog closes itself on Cancel regardless of the shell wiring, so
    // "the prompt is gone" cannot tell a real dismissal from one that left
    // the gate stuck holding an open prompt — and a stuck gate suppresses
    // every workspace chord, which is the actual user-facing defect. These
    // post-cancel steps are smoke only: the Playwright shim was caught
    // reporting all of them green against a deliberately no-op onDismiss
    // (finding F99), so they do NOT discriminate broken wiring. The durable
    // guard for that claim is the structural source assertion in
    // src/keys/confirmDeleteTrash.test.ts ("main.tsx wires the prompt to
    // the gate"). Kept because they exercise the real webview after Cancel
    // (ArrowDown off the first row, F8 raising the prompt again) and would
    // catch a hard crash or hang.
    await page.keyboard.press("ArrowDown");
    await expect(
      cursorRow,
      "no cursor row after ArrowDown — the workspace never came back from the prompt",
    ).toBeVisible({ timeout: 15_000 });
    await expect
      .poll(async () => (await cursorRow.getAttribute("aria-label")) ?? "", {
        message:
          "ArrowDown did not move the cursor after Cancel — dismissal left the confirm " +
          "gate stuck suppressing workspace chords",
        timeout: 15_000,
      })
      .not.toBe(cursorName);
    await page.keyboard.press("F8");
    await expect(
      prompt,
      "F8 after Cancel raised no prompt — dismissal left the confirm gate stuck",
    ).toBeVisible({ timeout: 15_000 });
    await page.click('[data-testid="confirm-delete-cancel"]');
  });
});
