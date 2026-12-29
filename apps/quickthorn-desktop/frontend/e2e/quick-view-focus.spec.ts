/**
 * Focused quick view + document card acceptance
 * (quick-view-focus-and-rich-preview, task 3.1).
 *
 * Spec: `openspec/changes/quick-view-focus-and-rich-preview/specs/desktop-viewer/spec.md`
 * — "Click focuses the preview and keys scroll it", "Esc and Tab return the
 * keyboard to the panel", "Clicking a listing leaves the focused preview",
 * "Preview scrolls without stealing the keyboard" (unfocused baseline), and
 * "PDF shows the card with a working open action".
 *
 * Click-to-focus is DOM focus only (design.md), routed around by
 * `keys/keyboardRoute.ts` — core's `active_side` never learns about it, so
 * every assertion below reads DOM state (a class, `document.activeElement`,
 * `scrollTop`) rather than a core query. New spec file per the implementer
 * brief's file guard — the other quick-view specs are pre-existing and
 * edit-denied.
 */
import { join } from "node:path";
import { rm, writeFile } from "node:fs/promises";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const SCROLL_SOURCE_LINES = 500;
// "0-" prefix: sorts before the default smoke-fixture entries (alpha/beta/
// gamma) under name-ascending order, so ArrowDown from this row always has
// a next row to land on (the unfocused-baseline scenario needs one).
const LONG_FILE_NAME = "0-quick-view-focus-scroll-source.txt";
const PDF_FILE_NAME = "quick-view-focus-sample.pdf";

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  fixture = await createSmokeFixture();

  // Long enough that the virtualized spacer exceeds the scroller's viewport
  // by a wide margin, so a single PageDown reliably moves scrollTop.
  const longBody = Array.from(
    { length: SCROLL_SOURCE_LINES },
    (_, i) => `quick-view-focus-line-${String(i).padStart(4, "0")}`,
  ).join("\n");
  await writeFile(join(fixture.root, LONG_FILE_NAME), `${longBody}\n`, "utf8");
  fixture.entryNames.push(LONG_FILE_NAME);

  // Content is irrelevant — document-kind detection is by extension alone
  // (`document_kind_for_extension`, quickthorn-core).
  await writeFile(join(fixture.root, PDF_FILE_NAME), "not a real pdf\n", "utf8");
  fixture.entryNames.push(PDF_FILE_NAME);

  desktop = await startDesktopWithFixture(fixture);
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
  desktop = undefined;
  fixture = undefined;
});

test.describe("desktop quick-view: click-to-focus, keyboard scroll, exit, document card", () => {
  test.use({ mode: "tauri" });

  test("click focuses the preview and scrolls it; Esc/Tab exit; a listing click also exits; .pdf shows the card", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("quickthorn-desktop fixture did not start");

    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(
      page.getByTestId("pane-left-rows").locator(".row").first(),
      "left pane has no rows — nothing to put the cursor on",
    ).toBeVisible({ timeout: 30_000 });

    const activeSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
    expect(activeSide, "expected exactly one active pane").toMatch(/^(left|right)$/);
    const cursorName = page.locator(
      `[data-testid="pane-${activeSide}-rows"] .row--cursor`,
    );

    const readScrollTop = async (): Promise<number> =>
      Number(
        JSON.parse(
          await page.evaluate(
            `JSON.stringify((document.querySelector('[data-testid="quick-view-scroller"]') || {}).scrollTop ?? null)`,
          ),
        ),
      );
    const activeElementTestId = async (): Promise<string | null> =>
      JSON.parse(
        await page.evaluate(
          `JSON.stringify(document.activeElement ? document.activeElement.getAttribute('data-testid') : null)`,
        ),
      );
    const hexRowCount = async (): Promise<number> =>
      Number(
        JSON.parse(
          await page.evaluate(
            `JSON.stringify(document.querySelectorAll('[data-testid^="quick-view-hex-"]').length)`,
          ),
        ),
      );

    await test.step("0: cursor onto the long text fixture", async () => {
      await page
        .locator(`[data-testid="pane-${activeSide}-rows"] .row[aria-label=${JSON.stringify(LONG_FILE_NAME)}]`)
        .click();
      await expect(cursorName, "cursor did not land on the long text fixture").toHaveAttribute("aria-label",
        LONG_FILE_NAME,
        { timeout: ASSERT_TIMEOUT_MS },
      );
    });

    await test.step("1: Ctrl+Q enables quick view on the long text fixture", async () => {
      await page.keyboard.press("Control+Q");
      // Ctrl can latch after Control+Q under WebKit's synthetic events.
      await page.keyboard.up("Control");
      await expect(page.getByTestId("quick-view"), "Ctrl+Q did not render quick view").toBeVisible(
        { timeout: ASSERT_TIMEOUT_MS },
      );
      await expect(page.getByTestId("quick-view-path")).toContainText(LONG_FILE_NAME, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(
        page.getByTestId("quick-view-line-0"),
        "quick view enabled but never rendered a text window",
      ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    });

    await test.step("2: unfocused baseline — Down still moves the panel cursor", async () => {
      await page.keyboard.press("ArrowDown");
      await expect
        .poll(async () => (await cursorName.getAttribute("aria-label")) ?? "", {
          message: "Down did not move the panel cursor while quick view was unfocused",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toBe(LONG_FILE_NAME);
      const movedTo = ((await cursorName.getAttribute("aria-label")) ?? "").trim();
      await expect(
        page.getByTestId("quick-view-path"),
        "quick view did not follow the unfocused cursor move",
      ).toContainText(movedTo, { timeout: ASSERT_TIMEOUT_MS });

      // Back onto the long text fixture for the focus scenarios below.
      await page.keyboard.press("ArrowUp");
      await expect(cursorName, "ArrowUp did not return the cursor to the long text fixture").toHaveAttribute("aria-label",
        LONG_FILE_NAME,
        { timeout: ASSERT_TIMEOUT_MS },
      );
      await expect(page.getByTestId("quick-view-path")).toContainText(LONG_FILE_NAME, {
        timeout: ASSERT_TIMEOUT_MS,
      });
    });

    await test.step("3: click focuses the preview (selected styling); PageDown is not captured by the panel and the preview itself scrolls, panel cursor unchanged", async () => {
      await page.getByTestId("quick-view-scroller").click();
      await expect(
        page.getByTestId("quick-view"),
        "click did not apply the quick-view--focused selected treatment",
      ).toHaveClass(/quick-view--focused/, { timeout: ASSERT_TIMEOUT_MS });

      // The fixture must actually be tall enough to scroll — otherwise a
      // stuck-at-0 scrollTop below would be a false pass.
      const scrollable = await page.getByTestId("quick-view-scroller").evaluate(
        "(el) => el.scrollHeight > el.clientHeight * 2",
      );
      expect(scrollable, "the long-text fixture must render a deep, scrollable window").toBe(true);

      // `page.keyboard.press` in this shim dispatches an untrusted
      // `KeyboardEvent` (see @srsholmes/tauri-playwright's `TauriKeyboard`),
      // which — per this project's `synthetic-input-blind-spot` history —
      // never triggers WebKitGTK's native default action (the real native
      // PgDn scroll only fires for genuine/XTEST-level input). So PageDown
      // here proves the half that IS observable end-to-end through the real
      // app: the keydown reaches `keys/keyboardRoute.ts`'s real global
      // listener with `document.activeElement` inside the focused preview,
      // and is bypassed rather than fed to core — the panel cursor must not
      // move and the scroller itself must not have been asked to page (no
      // native default ran, so scrollTop must still read exactly 0).
      const before = await readScrollTop();
      expect(before, "scroller must start at the top before the focused PageDown").toBe(0);
      await page.keyboard.press("PageDown");
      expect(
        await readScrollTop(),
        "an unbypassed PageDown would have fed cursor.down and reset the preview to a new file's top",
      ).toBe(before);

      // Prove the preview surface itself really does scroll while focused —
      // the same DOM scrollTop + native `scroll` event technique this
      // suite already trusts for deep-scroll proofs (file-preview.spec.ts),
      // driven here through the real controller/`ensureWindow` path.
      await page.getByTestId("quick-view-scroller").evaluate(
        "(el) => { el.scrollTop = 400; el.dispatchEvent(new Event('scroll')); }",
      );
      await expect
        .poll(readScrollTop, {
          message: "the focused preview did not accept a scroll",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBeGreaterThan(before);

      // The core active-pane cursor must not have moved — the scroll key
      // stayed local to the focused preview (keyboardRoute bypass).
      await expect(
        cursorName,
        "PageDown on the focused preview moved the panel cursor",
      ).toHaveAttribute("aria-label", LONG_FILE_NAME);
    });

    await test.step("4: Tab exits the focused preview back to the panel without switching panes", async () => {
      await page.keyboard.press("Tab");
      await expect
        .poll(activeElementTestId, {
          message: "Tab did not return DOM focus to the active pane rows",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(`pane-${activeSide}-rows`);
      await expect
        .poll(async () => (await page.getByTestId("quick-view").getAttribute("class")) ?? "", {
          message: "quick-view--focused class remained after Tab",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toMatch(/quick-view--focused/);
      const stillActiveSide = await page.getAttribute('.pane[data-active="true"]', "data-side");
      expect(stillActiveSide, "Tab must not switch panes while exiting the focused preview").toBe(
        activeSide,
      );
    });

    await test.step("5: click re-focuses the preview, then Esc exits and Down moves the panel cursor", async () => {
      await page.getByTestId("quick-view-scroller").click();
      await expect(page.getByTestId("quick-view")).toHaveClass(/quick-view--focused/, {
        timeout: ASSERT_TIMEOUT_MS,
      });

      await page.keyboard.press("Escape");
      await expect
        .poll(activeElementTestId, {
          message: "Escape did not return DOM focus to the active pane rows",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .toBe(`pane-${activeSide}-rows`);

      await page.keyboard.press("ArrowDown");
      await expect
        .poll(async () => (await cursorName.getAttribute("aria-label")) ?? "", {
          message: "Down after Escape did not move the panel cursor",
          timeout: ASSERT_TIMEOUT_MS,
        })
        .not.toBe(LONG_FILE_NAME);
      // Focus stayed with the panel for that Down (never reclaimed by the
      // now-unfocused scroller) — the scrollTop delta it might carry is
      // only the cursor-follow reload's own fresh window, not a scroll key
      // captured by the preview.
      expect(await activeElementTestId()).toBe(`pane-${activeSide}-rows`);
    });

    await test.step("6: clicking a listing row leaves the focused preview", async () => {
      // Land back on the long text fixture, then focus the preview again.
      await page
        .locator(`[data-testid="pane-${activeSide}-rows"] .row[aria-label=${JSON.stringify(LONG_FILE_NAME)}]`)
        .click();
      await expect(cursorName).toHaveAttribute("aria-label", LONG_FILE_NAME, { timeout: ASSERT_TIMEOUT_MS });
      await page.getByTestId("quick-view-scroller").click();
      await expect(page.getByTestId("quick-view")).toHaveClass(/quick-view--focused/, {
        timeout: ASSERT_TIMEOUT_MS,
      });

      // The normal pointer plan runs for a listing click even while the
      // preview is focused — it is not swallowed or blocked by the focused
      // overlay, and it lands the cursor on the clicked row.
      //
      // The complementary DOM-focus-transfer half of this scenario ("…and
      // subsequent navigation keys drive the listing, not the preview") is
      // real product behavior (`design.md`: clicking a listing routes the
      // normal pointer plan, which the browser's own focus-follows-click
      // default then hands to the clicked row's focusable ancestor) but is
      // outside what this harness can drive: this shim's click command
      // (`tauri-plugin-playwright`'s `Command::Click`) calls the DOM
      // `el.click()` method, which — per the DOM spec — dispatches only a
      // `click` event and never a `mousedown`, so the native focus-shift
      // default action (tied to real mousedown processing, not to generic
      // `dispatchEvent`/`.click()`) never runs. Same family as this
      // project's documented `synthetic-input-blind-spot`. Esc/Tab (step 4
      // and step 5 above) exercise the same exit-to-panel postcondition
      // through the app's own explicit `restoreQuickViewFocus` path, which
      // IS driven by a real DOM focus check.
      await page
        .locator(`[data-testid="pane-${activeSide}-rows"] .row[aria-label=${JSON.stringify(PDF_FILE_NAME)}]`)
        .click();
      await expect(cursorName, "clicking a listing row did not move the panel cursor").toHaveAttribute("aria-label",
        PDF_FILE_NAME,
        { timeout: ASSERT_TIMEOUT_MS },
      );
    });

    await test.step("7: the .pdf cursor target shows the document card, no hex rows, and the open action dispatches", async () => {
      await expect(page.getByTestId("quick-view-path")).toContainText(PDF_FILE_NAME, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      const card = page.getByTestId("quick-view-document-card");
      await expect(card, "PDF cursor target did not present the document card").toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await expect(card).toContainText("PDF document");
      await expect(card).toContainText(PDF_FILE_NAME);

      const openButton = page.getByTestId("quick-view-open-system");
      await expect(openButton, "document card missing its open-in-system-viewer action").toBeVisible(
        { timeout: ASSERT_TIMEOUT_MS },
      );

      await expect(
        page.getByTestId("quick-view-scroller"),
        "a document-card target must not also render the hex/text scroller",
      ).toHaveCount(0);
      expect(await hexRowCount(), "PDF document card rendered hex rows").toBe(0);

      // "asserting the button exists and dispatches without error is
      // enough" (brief) — no external-app assertion.
      await openButton.click();
      await expect(card, "the card must survive dispatching file.open_system").toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
    });
  });
});
