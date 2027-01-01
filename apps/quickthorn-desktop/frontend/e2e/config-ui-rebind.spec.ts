/**
 * A rebind made in the Config UI is reported, listed, and actually changes
 * what the chord does — driven against the real WebKitGTK webview.
 *
 * Spec: openspec/changes/phase-7-ii-config-ui — `shell-acceptance`'s
 * "Playwright covers the paths that were broken", second of the three. Every
 * rebind was refused before task 1.1: the shell never attached a user keymap
 * store, so the editor could report nothing and change nothing. Unit tests
 * cannot see that — they mock the dispatch — and neither can the keyboard
 * spec, which never leaves the Appearance section.
 *
 * Four claims, in order, each stronger than the last:
 *
 *   1. the editor captures a chord pressed at an armed field,
 *   2. it *reports* what it recorded (the inline notice names the chord),
 *   3. the listing shows the command bound at it, and
 *   4. — the one that cannot be faked — with Settings closed, pressing that
 *      chord in the panel runs the command. That only happens if the rebind
 *      reached the keymap file and the shell recomposed, with no restart.
 *
 * ## Harness limits this spec works within (do not "fix" these back)
 *
 * - **`page.keyboard.press("Tab")` cannot move focus.**
 *   `@srsholmes/tauri-playwright` dispatches synthetic `KeyboardEvent`s, and
 *   an untrusted event never triggers a native *default action*. Focus is
 *   moved with an explicit `page.focus(...)`, never asserted to follow from
 *   Tab. `config-ui-keyboard.spec.ts`'s header documents this at length.
 * - **Esc cannot close a `<dialog>`** for the same reason (native
 *   `cancel`→`close` is a default action). Settings is closed by clicking its
 *   own Close button, whose `onClick` is app JS — a real dismissal path, not
 *   a harness back door.
 * - **Negated matchers cannot be used to wait for a change.** This plugin's
 *   matchers poll for the *positive* condition and let Playwright invert the
 *   result afterwards, so `.not.toHaveX(old)` passes instantly while the old
 *   value is still on screen. Step 5 uses `expect(...).toPass` instead.
 * - **Every `press()` is awaited.** `PluginClient.send()` tracks one
 *   in-flight response resolver; a second send issued before the first
 *   resolves steals it and hangs the first permanently.
 *
 * One test per file, like `smoke.spec.ts` and `config-ui-keyboard.spec.ts`:
 * the desktop and its `/tmp/quickthorn-playwright.sock` are per-file state.
 */
import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const ATTACH_TIMEOUT_MS = 45_000;

/**
 * The chord this spec binds. Nothing in the shipped default keymap uses it —
 * asserted below against the app's own listing before the rebind rather than
 * trusted, so a future default binding on it fails loudly instead of letting
 * the test pass without proving anything.
 */
const REBIND_CHORD = "Ctrl+Alt+F9";
/** The same chord in `page.keyboard.press` spelling (DOM modifier names). */
const REBIND_CHORD_PRESS = "Control+Alt+F9";
/**
 * The command rebound, and why this one. A key binding dispatches with no
 * arguments, and `Command::RebindKey` refuses any command whose handler needs
 * some (31 of the catalog's do) — `panel.switch` takes `quickthorn_core::NoArgs`,
 * which is also why the shipped map can bind it to a bare `Tab`. Its effect
 * is *visible in the DOM without any editor state*: the active pane flips,
 * which is exactly the side effect `smoke.spec.ts` already uses to prove a
 * chord ran.
 */
const REBIND_COMMAND = "panel.switch";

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

test.describe("Config UI keymap editor", () => {
  test.use({ mode: "tauri" });

  test("a rebind is reported, listed, and changes what the chord does live", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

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

    await test.step("1: open Settings and move to the Keymap section", async () => {
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette, "Ctrl+P did not open the command palette").toBeVisible({
        timeout: 15_000,
      });
      await page.keyboard.type("Open Settings");
      const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
      await expect(
        settingsRow,
        "'Open Settings' was not the highlighted option after filtering the palette",
      ).toHaveClass(/shell-overlay__row--active/);
      await page.keyboard.press("Enter");
      await expect(
        page.locator('[data-testid="settings-overlay"]'),
        "confirming 'Open Settings' from the palette did not open the Settings overlay",
      ).toBeVisible({ timeout: 15_000 });

      // The section nav takes focus on mount, so ArrowDown needs no Tab.
      // Keymap is the second section below Appearance, after File colours.
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("ArrowDown");
      await expect(
        page.locator('[data-testid="settings-section-keymap"]'),
        "ArrowDown on the section nav did not move the shown section to Keymap",
      ).toBeVisible({ timeout: 10_000 });
    });

    const bindingsRow = page.locator(`[data-testid="keymap-bindings-${REBIND_COMMAND}"]`);
    let titleBefore = "";

    await test.step("2: narrow the command list to the command under test", async () => {
      // `page.type` focuses the field first and fires real `input` events —
      // the same path a user typing into the filter takes.
      await page.type('[data-testid="keymap-filter"]', REBIND_COMMAND);

      await expect(
        page.locator(`[data-testid="keymap-command-${REBIND_COMMAND}"]`),
        `the filter found no '${REBIND_COMMAND}' row`,
      ).toBeVisible({ timeout: 15_000 });

      // Everything asserted afterwards is measured here, from the app: the
      // command's title (which the notice must name) and the chords it is
      // currently bound at (which must NOT already include the one about to
      // be recorded, or the whole test would prove nothing).
      titleBefore =
        (await page.textContent(
          `[data-testid="keymap-command-${REBIND_COMMAND}"] .shell-overlay__row-title`,
        )) ?? "";
      expect(titleBefore.length, "could not read the command's title from the listing")
        .toBeGreaterThan(0);

      const chordsBefore = (await bindingsRow.textContent()) ?? "";
      expect(
        chordsBefore,
        `${REBIND_CHORD} is already a live binding — pick a chord the shipped keymap ` +
          `leaves free, or this test cannot tell a rebind from the status quo`,
      ).not.toContain(REBIND_CHORD);
    });

    await test.step("3: arm the highlighted row and press the chord", async () => {
      await page.focus('[data-testid="keymap-command-list"]');
      await expect(
        page.locator('[data-testid="keymap-command-list"]'),
        "explicit .focus() did not focus the command list",
      ).toBeFocused({ timeout: 5_000 });

      // The narrowed list highlights its first row, which must be the command
      // above — asserted rather than assumed, since Enter arms *the
      // highlighted* row and arming the wrong one would rebind something else.
      await expect(
        page.locator(
          `.shell-overlay__row--active[data-testid="keymap-command-${REBIND_COMMAND}"]`,
        ),
        `'${REBIND_COMMAND}' was not the highlighted row after filtering`,
      ).toBeVisible({ timeout: 10_000 });

      await page.keyboard.press("Enter");
      await expect(
        page.locator('[data-testid="keymap-armed"]'),
        "Enter on the command list did not arm the binding field",
      ).toBeVisible({ timeout: 10_000 });

      await page.keyboard.press(REBIND_CHORD_PRESS);
    });

    await test.step("4: the rebind is reported inline and shows up in the listing", async () => {
      const notice = page.locator('[data-testid="keymap-displaced"]');
      await expect(
        notice,
        "no inline notice after the capture — the rebind was not reported (a `keymap-error` " +
          "in its place means core refused the rebind)",
      ).toBeVisible({ timeout: 15_000 });
      await expect(
        notice,
        "the notice must name the chord actually recorded and the command it now reaches",
      ).toHaveText(new RegExp(`Bound ${REBIND_CHORD.replace(/\+/g, "\\+")} to ${titleBefore}`));
      await expect(
        page.locator('[data-testid="keymap-error"]'),
        "the keymap editor reported an error alongside the rebind",
      ).toHaveCount(0, { timeout: 5_000 });

      await expect(
        bindingsRow,
        "the listing still does not show the new chord — the rebind never reached the keymap",
      ).toContainText(REBIND_CHORD, { timeout: 15_000 });
    });

    await test.step("5: the chord now really runs the command in the live window", async () => {
      // Esc cannot close a dialog here (see file header), so use the overlay's
      // own Close button — addressed as a direct child, to avoid the Keymap
      // section's own `.shell-overlay__actions` strip inside the panel.
      await page.click(
        'dialog[data-testid="settings-overlay"] > .shell-overlay__actions > .shell-overlay__btn',
      );
      await expect(
        page.locator('[data-testid="settings-overlay"]'),
        "the Settings overlay did not close",
      ).toHaveCount(0, { timeout: 10_000 });

      const activeBefore = await page.getAttribute('.pane[data-active="true"]', "data-side");
      expect(activeBefore, "expected exactly one active pane before the chord").toMatch(
        /^(left|right)$/,
      );

      await page.keyboard.press(REBIND_CHORD_PRESS);

      // The point of the step: nothing about the editor's own state is
      // consulted. The assertion is that the *panel* reacted, which can only
      // happen if the shell recomposed its keymap after RebindKey and the
      // chord now resolves to a command — with no restart in between.
      const flipped = activeBefore === "left" ? "right" : "left";
      await expect(
        page.locator(`.pane[data-side="${flipped}"][data-active="true"]`),
        `${REBIND_CHORD} did not flip the active pane away from ${activeBefore} — the ` +
          `rebind was reported but the running keymap never changed`,
      ).toBeVisible({ timeout: 15_000 });
    });
  });
});
