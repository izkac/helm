/**
 * Keyboard-only proof for the Config UI (Settings) overlay shell.
 *
 * Spec: openspec/changes/phase-7-ii-config-ui
 *
 * The shell and its Appearance theme picker landed with `onKeyDown`,
 * `tabIndex`, and `aria-activedescendant` wiring, but no automated test ever
 * drove that wiring through a real webview — `vitest` here is
 * `environment: "node"` and only unit-tests the pure keyboard arithmetic
 * (`clampSettingsIndex`, `clampChoiceIndex`, …), never the DOM glue. This spec
 * drives the packaged WebKitGTK webview to check that a keyboard-only user
 * can:
 *
 *   1. open Settings via the command palette (`Ctrl+P` → "Open Settings"),
 *   2. move between sections with arrow keys and see the shown section
 *      actually change,
 *   3. Tab into the Appearance section's theme list, and
 *   4. pick a different theme and see `<html data-theme>` actually change.
 *
 * No mouse clicks anywhere — every interaction below is `page.keyboard`.
 *
 * ## Step 3 is a known harness gap, not a proven app bug
 *
 * `@srsholmes/tauri-playwright` (the bridge this suite attaches through)
 * implements every `page.keyboard.*` call — see its Rust half,
 * `tauri-plugin-playwright-0.4.1/src/server.rs` — as
 * `el.dispatchEvent(new KeyboardEvent('keydown', {…}))` run inside the
 * webview. Events constructed this way are untrusted (`isTrusted: false`),
 * and per the DOM spec an untrusted event NEVER triggers a browser's native
 * *default action* — only `addEventListener` callbacks see it. Native
 * Tab-order focus advancement is exactly such a default action with no app
 * JS behind it (`SettingsOverlay.tsx` / `AppearanceSection.tsx` deliberately
 * rely on the browser's own focus order rather than an explicit Tab
 * handler — see those files' header comments). So this harness cannot durably
 * exercise "does Tab move focus here" for *any* component, including this
 * one: it is not able to prove or disprove that a real, physical Tab key
 * (a trusted event) reaches the theme list. `smoke.spec.ts`'s own Tab
 * assertion only works because that Tab is caught by an explicit
 * `window.addEventListener("keydown", …)` chord handler that calls
 * `preventDefault()` itself — i.e. it never relied on the native default
 * action either.
 *
 * Do NOT "fix" step 3 back to `page.keyboard.press("Tab")` plus a focus
 * assertion — no assertion of that shape can ever pass in this harness, for
 * any component, so it would just turn this spec permanently RED again for
 * a claim the harness is structurally unable to prove either way. Instead,
 * step 3 asserts the one thing this harness CAN prove: the theme list
 * carries `tabindex="0"`, i.e. it really is a native Tab stop (not `-1` or
 * absent) — a real, physical Tab key has somewhere to land, this harness's
 * synthetic one simply cannot demonstrate that it does. It then focuses the
 * list explicitly via `page.evaluate(...).focus()` — clearly not a keyboard
 * action, and not proof Tab itself works — purely so the remaining,
 * genuinely keyboard-driven steps (arrow keys, Enter) have a focused list to
 * act on and can still verify the rest of the shell's keyboard wiring.
 */
import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";
import { rowHeightPx } from "./helpers/rowGeometry.ts";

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

test.describe("Config UI keyboard-only path", () => {
  test.use({ mode: "tauri" });

  test("Ctrl+P -> Open Settings -> section arrows -> Tab -> theme arrow changes data-theme", async ({
    tauriPage,
  }) => {
    test.setTimeout(90_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 30_000 },
    );

    // Fail closed on the placeholder page before anything else — same
    // guard as smoke.spec.ts, so a missing `dist` build reads as this
    // clear message rather than a confusing downstream timeout.
    const html = await page.content();
    expect(
      html.includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER}); ` +
        `run: cd apps/quickthorn-desktop/frontend && npm ci && npm run build`,
    ).toBe(false);

    // Boot anchor: wait for the workspace panes so we know the shell has
    // finished its initial Query round trips (and window listener for
    // chords is live) before we start sending keys.
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // Baseline theme, read from the app itself (the smoke fixture's
    // settings.toml pins `ui.theme = "dark"`, but we assert on what the
    // live DOM says, not on that hardcoded value).
    const themeBefore = await page.getAttribute("html", "data-theme");
    expect(themeBefore, "expected an explicit baseline data-theme (fixture pins theme=dark)").not
      .toBeNull();

    await test.step("1: open Settings via Ctrl+P -> 'Open Settings' (no default binding exists)", async () => {
      await page.keyboard.press("Control+P");

      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette, "Ctrl+P did not open the command palette").toBeVisible({
        timeout: 15_000,
      });

      // Narrow to the "Open Settings" command by typing into the (already
      // focused, per PaletteOverlay onMount) filter input — narrowing text
      // is a keyboard action, not a mouse one.
      await page.keyboard.type("Open Settings");

      const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
      await expect(settingsRow, "palette filter found no 'Open Settings' row").toBeVisible({
        timeout: 15_000,
      });
      await expect(
        settingsRow,
        "'Open Settings' row was not the highlighted option after filtering",
      ).toHaveClass(/shell-overlay__row--active/);

      await page.keyboard.press("Enter");

      await expect(
        page.locator('[data-testid="settings-overlay"]'),
        "confirming 'Open Settings' from the palette did not open the Settings overlay",
      ).toBeVisible({ timeout: 15_000 });
    });

    await test.step("2: arrow keys move between sections and the shown section changes", async () => {
      // The section nav list grabs focus itself on mount (SettingsOverlay
      // onMount), so ArrowDown/Up here need no extra Tab first.
      await expect(
        page.locator('[data-testid="settings-section-appearance"]'),
        "Settings did not open on the Appearance section by default",
      ).toBeVisible({ timeout: 10_000 });

      await page.keyboard.press("ArrowDown");
      await expect(
        page.locator('[data-testid="settings-section-file-colors"]'),
        "ArrowDown on the section nav did not move the shown section from Appearance to File colours",
      ).toBeVisible({ timeout: 10_000 });

      await page.keyboard.press("ArrowUp");
      await expect(
        page.locator('[data-testid="settings-section-appearance"]'),
        "ArrowUp on the section nav did not move the shown section back to Appearance",
      ).toBeVisible({ timeout: 10_000 });
    });

    const themeList = page.locator('[data-testid="appearance-theme-list"]');
    await expect(
      themeList,
      "Appearance theme list never rendered (loadTheme() query stuck?)",
    ).toBeVisible({ timeout: 15_000 });

    await test.step("3: the theme list is a real Tab stop; focus it explicitly to continue (see file header — native Tab cannot be asserted in this harness)", async () => {
      // The provable claim: the list is really in the native tab order, not
      // e.g. tabindex="-1" or missing tabindex entirely. This is NOT "Tab
      // moves focus here" — see the file header for why no assertion of
      // that shape can pass in this harness — but it is the closest thing
      // to it this harness can actually demonstrate.
      await expect(
        themeList,
        "theme list must carry tabindex=\"0\" to be a real Tab stop for a physical keyboard user",
      ).toHaveAttribute("tabindex", "0");

      // Explicit, non-keyboard focus so the remaining genuinely
      // keyboard-driven steps (ArrowDown/Enter below) have something to act
      // on. Does not prove or stand in for native Tab — see file header.
      await page.evaluate(
        `(function(){ document.querySelector('[data-testid="appearance-theme-list"]').focus(); })()`,
      );
      await expect(themeList, "explicit .focus() did not focus the theme list").toBeFocused({
        timeout: 5_000,
      });
    });

    await test.step("4: picking a different theme from the (focused) list changes <html data-theme>", async () => {
      // THEME_OPTIONS order is [system, dark, light, night-quickthorn] (theme.ts
      // EXPLICIT_THEMES insertion order). The fixture pins `dark`, so
      // ArrowDown moves the highlight to `light` — a theme with its own
      // concrete `data-theme` value, avoiding the "system" case
      // (deliberately no attribute at all, ADR-0049) which would make a
      // "did it really change" assertion ambiguous.
      const activeThemeRow = page.locator(
        ".shell-overlay__row--active[data-testid^='appearance-theme-']",
      );
      const idBefore = await activeThemeRow.getAttribute("data-testid");
      expect(idBefore, "no theme row was highlighted before the pick").not.toBeNull();

      // Fire ArrowDown then Enter with no artificial wait between them —
      // exactly what a normal keyboard-only user does ("arrow to the
      // option, hit Enter to confirm it") and exactly what the operator
      // brief asked this test to do. The two presses ARE awaited
      // sequentially (not fired concurrently) — `PluginClient.send()`
      // (`@srsholmes/tauri-playwright`'s socket-client.ts) tracks only one
      // in-flight response resolver at a time; a second `send()` issued
      // before the first's response line arrives silently steals that
      // resolver, permanently hanging the first command's promise and
      // misattributing its response to the second. That is a harness
      // transport limitation, not something this test is trying to
      // exercise — the app-level race below needs the two *key events* to
      // land close together, not the two *socket commands* to be in flight
      // at once, and `await`ing each press still leaves plenty of room for
      // that, since dispatching a keydown resolves as soon as the app's
      // synchronous handler returns, well before its async pick settles.
      //
      // This sequence used to surface a real, INTERMITTENT race:
      // `AppearanceSection.tsx` derived the "current" option for Enter's
      // handler from the `theme()` *signal*, which only updates once
      // `selectTheme`'s (appearance.ts) `dispatch` → `loadTheme` → re-apply
      // round trip resolves. If Enter's keydown was processed before
      // ArrowDown's own round trip had resolved and updated that signal,
      // Enter's "reaffirm" re-dispatched the OLD theme — silently reverting
      // the pick the user just made a moment earlier. Across repeated manual
      // runs during the original investigation, this exact
      // ArrowDown-then-Enter sequence reverted the pick in roughly half of
      // them.
      //
      // Fixed by `ThemeListController` (appearance.ts): both `move()`
      // (ArrowDown/ArrowUp) and `confirmHighlighted()` (Enter) now read a
      // local `#highlightIndex` field that `move()` updates synchronously,
      // never the async-applied theme signal — so Enter can no longer read
      // back a value older than the arrow press that just moved it. This
      // step keeps exercising the exact same race-prone sequence as a
      // regression guard for that fix.
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");

      const idAfter = await activeThemeRow.getAttribute("data-testid");

      // The real assertion (ADR-0049): the root `data-theme` attribute must
      // have actually changed, and stayed changed, to the theme now
      // highlighted — not silently reverted by Enter's stale re-affirm.
      await expect(async () => {
        const themeAfter = await page.getAttribute("html", "data-theme");
        expect(
          themeAfter,
          `data-theme is "${themeAfter}" — it should have changed from "${themeBefore}" ` +
            `and STAYED changed after ArrowDown+Enter picked a different theme (row ` +
            `${idAfter}). If this is failing back to "${themeBefore}", Enter's ` +
            `re-affirm raced ArrowDown's still-pending async pick() and reverted it ` +
            `(see this step's comment above) — a real defect, not a harness quirk.`,
        ).not.toBe(themeBefore);
        expect(
          themeAfter,
          "data-theme should be a concrete value, not system's null",
        ).not.toBeNull();
      }).toPass({ timeout: 15_000 });
    });
  });

  test("density pick from the Appearance section changes data-density and the --row-height token", async ({
    tauriPage,
  }) => {
    test.setTimeout(90_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 30_000 },
    );
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // The theme test above deliberately leaves the Settings overlay open;
    // this test shares the same running app, so close it before Ctrl+P
    // (an open dialog owns the keyboard).
    if (await page.locator('[data-testid="settings-overlay"]').isVisible()) {
      await page.keyboard.press("Escape");
      await expect(page.locator('[data-testid="settings-overlay"]')).toBeHidden({
        timeout: 10_000,
      });
    }

    // Baseline: the fixture does not pin ui.density, so the shipped default
    // grid applies — no data-density attribute, --row-height at 22px.
    const densityBefore = await page.getAttribute("html", "data-density");
    const rowHeightBefore = await page.evaluate(
      `getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim()`,
    );

    await test.step("open Settings via Ctrl+P -> 'Open Settings'", async () => {
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: 15_000 });
      await page.keyboard.type("Open Settings");
      // Wait for the filter to settle on the row before confirming —
      // Enter fired against an unfiltered list confirms whatever was
      // highlighted then (same wait the theme test above uses).
      const settingsRow = palette.locator(".shell-overlay__row", { hasText: "Open Settings" });
      await expect(settingsRow).toBeVisible({ timeout: 15_000 });
      await expect(settingsRow).toHaveClass(/shell-overlay__row--active/);
      await page.keyboard.press("Enter");
      await expect(page.locator('[data-testid="settings-overlay"]')).toBeVisible({
        timeout: 15_000,
      });
    });

    const densityList = page.locator('[data-testid="appearance-density-list"]');
    await expect(
      densityList,
      "Appearance density list never rendered (loadDensity() query stuck?)",
    ).toBeVisible({ timeout: 15_000 });

    await test.step("the density list is a real Tab stop; focus it explicitly (same harness limitation as the theme list — see file header)", async () => {
      await expect(densityList).toHaveAttribute("tabindex", "0");
      await page.evaluate(
        `(function(){ document.querySelector('[data-testid="appearance-density-list"]').focus(); })()`,
      );
      await expect(densityList).toBeFocused({ timeout: 5_000 });
    });

    await test.step("ArrowDown+Enter picks compact: data-density set, --row-height re-picked", async () => {
      // DENSITY_OPTIONS order is [default, compact, comfortable]
      // (appearance.ts, derived from theme.ts EXPLICIT_DENSITIES). The
      // fixture holds the default, so ArrowDown highlights `compact` — a
      // density with a concrete data-density value, avoiding the ambiguous
      // "default means no attribute" case for the change assertion.
      await page.keyboard.press("ArrowDown");
      await page.keyboard.press("Enter");

      await expect(async () => {
        const densityAfter = await page.getAttribute("html", "data-density");
        expect(
          densityAfter,
          `data-density is "${densityAfter}" — it should have changed from ` +
            `"${densityBefore}" after ArrowDown+Enter picked compact`,
        ).toBe("compact");
        const rowHeightAfter = await page.evaluate(
          `getComputedStyle(document.documentElement).getPropertyValue("--row-height").trim()`,
        );
        expect(
          rowHeightAfter,
          `--row-height is "${rowHeightAfter}" (was "${rowHeightBefore}") — the compact ` +
            `density must re-pick the token the virtualizer reads`,
        ).toBe(`${rowHeightPx("compact")}px`);
      }).toPass({ timeout: 15_000 });
    });
  });
});
