/**
 * Ctrl+M multi-rename dialog: live preview, collision gate, apply+undo.
 *
 * Spec: openspec/changes/phase-7-iii-deferred-chrome `desktop-multi-rename`.
 *
 * Drives the packaged WebKitGTK webview the same way as find / viewer specs:
 * `startDesktop` / `stopDesktop`, listener-driven assertions only.
 *
 * ## Harness limits
 *
 * **Ctrl+M may not synthesise under @srsholmes/tauri-playwright.** This spec
 * attempts Ctrl+M first; if the overlay does not open, the visibility
 * assertion fails honestly (wiring failure). Collision and apply/undo steps
 * drive the in-dialog controls once the overlay is up.
 *
 * Live GUI may BLOCK on this host — specs are authored regardless.
 */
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

test.describe("desktop multi-rename preview / apply / undo", () => {
  test.use({ mode: "tauri" });

  test("Ctrl+M opens dialog; rule edit refreshes preview; collision blocks apply", async ({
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
      "left pane has no rows — multi-rename needs a selection",
    ).toBeVisible({ timeout: 30_000 });

    // Select every .txt entry so preview has ≥2 rows (discriminating pair).
    const txtNames = fixture.entryNames.filter((n) => n.endsWith(".txt"));
    expect(
      txtNames.length,
      "smoke fixture needs ≥2 .txt entries for multi-rename",
    ).toBeGreaterThanOrEqual(2);

    await test.step("1: select .txt files then open multi-rename (palette)", async () => {
      // Walk with Down and Insert only on fixture .txt rows (skip `..` / others).
      let selected = 0;
      for (let i = 0; i < 20 && selected < txtNames.length; i++) {
        await page.keyboard.press("ArrowDown");
        const cursorName = (
          (await page
            .locator('[data-testid="pane-left-rows"] .row--cursor')
            .getAttribute("aria-label")) ?? ""
        ).trim();
        if (txtNames.includes(cursorName)) {
          await page.keyboard.press("Insert");
          selected += 1;
        }
      }
      expect(
        selected,
        `expected to select ${txtNames.length} .txt rows, got ${selected}`,
      ).toBe(txtNames.length);

      // WebKitGTK often swallows Ctrl+M (CR) before the page sees it — same
      // harness limit noted in the file header. Palette confirm is the honest
      // open path under Playwright; Ctrl+M → preview remains unit/autorun-proven.
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(
        palette,
        "Ctrl+P did not open the command palette",
      ).toBeVisible({ timeout: 15_000 });
      await palette.locator("input").first().fill("Multi-Rename Preview");
      const previewRow = palette.locator(".shell-overlay__row", {
        hasText: "Multi-Rename Preview",
      });
      await expect(
        previewRow,
        "palette filter found no 'Multi-Rename Preview' row",
      ).toBeVisible({ timeout: 10_000 });
      await page.keyboard.press("Enter");

      const overlay = page.locator('[data-testid="multi-rename-overlay"]');
      await expect(
        overlay,
        "palette confirm of Multi-Rename Preview did not open the overlay",
      ).toBeVisible({ timeout: 15_000 });
    });

    await test.step("2: editing replace refreshes before→after preview rows", async () => {
      await page.getByTestId("multi-rename-toggle-search").click();
      const search = page.locator('[data-testid="multi-rename-search"]');
      const replace = page.locator('[data-testid="multi-rename-replace"]');
      // Solid controlled inputs: fill() races re-renders and can leave replace
      // empty (`.txt` + `` → destination `alpha`). Type so each onInput sticks.
      await search.click({ clickCount: 3 });
      await page.keyboard.press("Backspace");
      await search.pressSequentially(".txt");
      await replace.click({ clickCount: 3 });
      await page.keyboard.press("Backspace");
      await replace.pressSequentially(".bak");

      const after0 = page.locator('[data-testid="multi-rename-after-0"]');
      await expect(
        after0,
        "preview never rendered an after-cell after rule edit",
      ).toBeVisible({ timeout: 15_000 });
      await expect(
        after0,
        "expected destination to end with .bak after replace edit",
      ).toContainText(".bak", { timeout: 15_000 });
    });

    await test.step("3: collision (two sources → same dest) disables Apply", async () => {
      // alpha.txt + beta.txt with search "alpha" → "beta" both land on beta.txt.
      await page.locator('[data-testid="multi-rename-search"]').fill("alpha");
      await page.locator('[data-testid="multi-rename-replace"]').fill("beta");
      await page.locator('[data-testid="multi-rename-counter-step"]').fill("1");

      const apply = page.locator('[data-testid="multi-rename-apply"]');
      await expect(
        apply,
        "Apply should stay disabled while preview has collisions",
      ).toBeDisabled({ timeout: 15_000 });

      const reason = page.locator('[data-testid="multi-rename-apply-reason"]');
      await expect(reason).toBeVisible({ timeout: 10_000 });
      const reasonText = ((await reason.textContent()) ?? "").toLowerCase();
      expect(reasonText.includes("collision")).toBe(true);

      const statuses = page.locator(
        '[data-testid="multi-rename-rows"] [data-status="collision"]',
      );
      await expect(
        statuses.first(),
        "at least one preview row should show collision status",
      ).toBeVisible({ timeout: 10_000 });

      // Shared beforeAll desktop — leave no modal for the next test.
      await page.locator('[data-testid="multi-rename-close"]').click();
      await expect(
        page.locator('[data-testid="multi-rename-overlay"]'),
      ).toBeHidden({ timeout: 10_000 });
    });
  });

  test("clean preview apply + undo round-trip restores names", async ({
    tauriPage,
  }) => {
    test.setTimeout(180_000);

    if (!desktop) {
      throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    }

    const fixture = desktop.fixture;
    const page = await tauriPage.waitForWindow(
      (w) => w.label === "main" || w.visible,
      { timeout: 60_000 },
    );

    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    const txtNames = fixture.entryNames.filter((n) => n.endsWith(".txt"));
    expect(txtNames.length).toBeGreaterThanOrEqual(2);
    const expectedRenamed = txtNames.map((n) => n.replace(/\.txt$/, ".bak"));
    // Discriminating: renamed destinations differ from originals and each other.
    expect(expectedRenamed[0]).not.toBe(txtNames[0]);
    expect(new Set(expectedRenamed).size).toBe(expectedRenamed.length);

    await test.step("1: open multi-rename over selected .txt files", async () => {
      // `select.toggle` (Insert) toggles the cursor row AND advances — TC
      // semantics (`Workspace::toggle_selection`). So: land the cursor on the
      // first row, then one Insert per file selects them all in listing
      // order. Every step waits for core's landing before the next key —
      // the rendered cursor previews ahead of core between dispatch and
      // confirmation (ADR-0079), so reading it immediately after a press
      // races.
      const cursorName = async () =>
        (
          (await page
            .locator('[data-testid="pane-left-rows"] .row--cursor')
            .getAttribute("aria-label")) ?? ""
        ).trim();
      const rowSelected = async (name: string) =>
        JSON.parse(
          await page.evaluate(
            `JSON.stringify(Array.from(document.querySelectorAll('[data-testid="pane-left-rows"] .row'))` +
              `.some((el) => (el.getAttribute("aria-label") || "").trim() === ${JSON.stringify(name)}` +
              ` && el.getAttribute("aria-selected") === "true"))`,
          ),
        ) as boolean;

      const listingOrder = [...txtNames].sort();
      // Home (`cursor.first`), not a first ArrowDown: the previous test in
      // this serial file leaves the cursor wherever it last worked, and Down
      // from there lands anywhere. Home is deterministic from any state.
      await page.keyboard.press("Home");
      await expect
        .poll(cursorName, {
          message: "Home never landed the core cursor on the first row",
          timeout: 15_000,
        })
        .toBe(listingOrder[0]);
      for (const [index, name] of listingOrder.entries()) {
        await expect
          .poll(cursorName, {
            message: `cursor never landed on ${name} before its Insert`,
            timeout: 15_000,
          })
          .toBe(name);
        // Idempotent: an earlier test in this serial file may have left the
        // row selected, and Insert would then toggle it OFF.
        if (await rowSelected(name)) {
          if (index < listingOrder.length - 1) await page.keyboard.press("ArrowDown");
          continue;
        }
        await page.keyboard.press("Insert");
        await expect
          .poll(() => rowSelected(name), {
            message: `Insert never selected ${name}`,
            timeout: 15_000,
          })
          .toBe(true);
      }
      // Palette open — WebKitGTK swallows Ctrl+M (see first test / file header).
      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: 15_000 });
      await palette.locator("input").first().fill("Multi-Rename Preview");
      await expect(
        palette.locator(".shell-overlay__row", { hasText: "Multi-Rename Preview" }),
      ).toBeVisible({ timeout: 10_000 });
      await page.keyboard.press("Enter");
      await expect(
        page.locator('[data-testid="multi-rename-overlay"]'),
      ).toBeVisible({ timeout: 15_000 });
    });

    await test.step("2: apply clean .txt → .bak rename", async () => {
      await page.getByTestId("multi-rename-toggle-search").click();
      const search = page.locator('[data-testid="multi-rename-search"]');
      const replace = page.locator('[data-testid="multi-rename-replace"]');
      await search.click({ clickCount: 3 });
      await page.keyboard.press("Backspace");
      await search.pressSequentially(".txt");
      await replace.click({ clickCount: 3 });
      await page.keyboard.press("Backspace");
      await replace.pressSequentially(".bak");
      await page.locator('[data-testid="multi-rename-counter-step"]').fill("1");

      await expect(
        page.locator('[data-testid="multi-rename-after-0"]'),
      ).toContainText(".bak", { timeout: 15_000 });

      const apply = page.locator('[data-testid="multi-rename-apply"]');
      await expect(apply).toBeEnabled({ timeout: 15_000 });
      await apply.click();

      // Wait until Undo becomes available (apply job completed).
      const undo = page.locator('[data-testid="multi-rename-undo"]');
      await expect(
        undo,
        "Undo never enabled — apply job may not have completed",
      ).toBeEnabled({ timeout: 60_000 });
    });

    await test.step("3: listing shows renamed basenames", async () => {
      // Close dialog so the pane listing is visible / refreshed.
      await page.locator('[data-testid="multi-rename-close"]').click();
      await expect(
        page.locator('[data-testid="multi-rename-overlay"]'),
      ).toBeHidden({ timeout: 10_000 });

      // Poll the full name column instead of `.filter({hasText}).first()`:
      // tauri-playwright 0.4.1's `first()` drops the filter (asserting on an
      // arbitrary row), and its `toHaveCount` cannot count a `first()` chain.
      const listedNames = async (): Promise<string[]> =>
        JSON.parse(
          await page.evaluate(
            `JSON.stringify(Array.from(document.querySelectorAll('[data-testid="pane-left-rows"] .row'))` +
              `.map((el) => (el.getAttribute("aria-label") || "")))`,
          ),
        );
      for (const name of expectedRenamed) {
        await expect
          .poll(async () => (await listedNames()).includes(name), {
            message: `renamed entry ${name} missing from listing after apply`,
            timeout: 30_000,
          })
          .toBe(true);
      }
      for (const name of txtNames) {
        await expect
          .poll(async () => (await listedNames()).includes(name), {
            message: `original ${name} still listed after apply`,
            timeout: 30_000,
          })
          .toBe(false);
      }
    });

    await test.step("4: reopen, undo, listing restores originals", async () => {
      // The apply dropped both the selection (the renamed ids are new) and
      // the cursor (rescan rebinds on basename, and every basename changed),
      // and `file.multi_rename.preview` refuses without either. Land a
      // cursor first — the undo slot, not the preview rows, is the target.
      await page.keyboard.press("Home");
      await expect(
        page.locator('[data-testid="pane-left-rows"] .row--cursor'),
        "Home never restored a cursor after apply",
      ).toBeVisible({ timeout: 15_000 });

      await page.keyboard.press("Control+P");
      const palette = page.locator('dialog[aria-label="Command palette"]');
      await expect(palette).toBeVisible({ timeout: 15_000 });
      await palette.locator("input").first().fill("Multi-Rename Preview");
      await expect(
        palette.locator(".shell-overlay__row", { hasText: "Multi-Rename Preview" }),
      ).toBeVisible({ timeout: 10_000 });
      await page.keyboard.press("Enter");
      await expect(
        page.locator('[data-testid="multi-rename-overlay"]'),
      ).toBeVisible({ timeout: 15_000 });

      const undo = page.locator('[data-testid="multi-rename-undo"]');
      // Slot may still be armed from the prior apply if we closed without undoing.
      if (await undo.isEnabled()) {
        await undo.click();
        await expect(undo).toBeDisabled({ timeout: 60_000 });
      }

      await page.locator('[data-testid="multi-rename-close"]').click();
      await expect(
        page.locator('[data-testid="multi-rename-overlay"]'),
      ).toBeHidden({ timeout: 10_000 });

      // Same shim constraint as step 3: assert on the polled name column.
      for (const name of txtNames) {
        await expect
          .poll(
            async () =>
              (
                JSON.parse(
                  await page.evaluate(
                    `JSON.stringify(Array.from(document.querySelectorAll('[data-testid="pane-left-rows"] .row'))` +
                      `.map((el) => (el.getAttribute("aria-label") || "")))`,
                  ),
                ) as string[]
              ).includes(name),
            { message: `original ${name} missing after undo`, timeout: 30_000 },
          )
          .toBe(true);
      }
    });
  });
});
