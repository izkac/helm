/**
 * first-class-file-preview product proof (tasks 4.1 / 4.2).
 *
 * Both surfaces render the shared FilePreview: the F3 viewer deep-scrolls a
 * multi-thousand-line file through bounded windows with syntax spans, wrap,
 * and an honest position; the Ctrl+Q pane scrolls with the wheel while the
 * keyboard drives the file list, survives a cursor burst without stale
 * frames, and its enablement survives a native restart (session store).
 *
 * Serial: the restart happens at the END of the persistence test and the
 * follow-up test attaches fresh (the shim has no mid-test reconnect).
 */
import { join } from "node:path";
import { rm, writeFile } from "node:fs/promises";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture, type SmokeFixture } from "./helpers/fixture.ts";
import { expect, test } from "./fixtures.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const SOURCE_LINES = 3000;

let desktop: RunningDesktop | undefined;
let fixture: SmokeFixture | undefined;

test.beforeAll(async () => {
  fixture = await createSmokeFixture();
  // A large "source" file: every line carries a keyword, a comment, and a
  // string so any window shows spans; distinct per-line text pins deep
  // windows to real offsets.
  const body = Array.from(
    { length: SOURCE_LINES },
    (_, i) => `let marker_${i} = "line-${i}"; // c${i}`,
  ).join("\n");
  await writeFile(join(fixture.root, "big-source.js"), `${body}\n`, "utf8");
  fixture.entryNames.push("big-source.js");
  desktop = await startDesktopWithFixture(fixture);
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
  desktop = undefined;
  fixture = undefined;
});

test.describe("shared file preview in the packaged WebKit product", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("F3: deep scroll by scrollbar, syntax spans, wrap, honest position", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("no desktop");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await page
      .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify("big-source.js")}]`)
      .click();
    await page.keyboard.press("F3");
    await expect(page.getByTestId("viewer-overlay")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("viewer-scroller")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    // First window renders with syntax spans from core.
    await expect(page.getByTestId("viewer-line-0")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const spanCounts = JSON.parse(
      await page.evaluate(`JSON.stringify({
        keyword: document.querySelectorAll('[data-testid="viewer-scroller"] .file-preview__seg--keyword').length,
        comment: document.querySelectorAll('[data-testid="viewer-scroller"] .file-preview__seg--comment').length,
        string: document.querySelectorAll('[data-testid="viewer-scroller"] .file-preview__seg--string').length,
      })`),
    );
    expect(spanCounts.keyword, "keyword spans render").toBeGreaterThan(0);
    expect(spanCounts.comment, "comment spans render").toBeGreaterThan(0);
    expect(spanCounts.string, "string spans render").toBeGreaterThan(0);

    // Drag-equivalent: ride the scrollbar to the end. The spacer covers the
    // indexed prefix and grows as each landed window extends the index —
    // the documented honest behavior — so the walk hops until the deepest
    // rendered line reaches the tail (bounded fetches the whole way).
    const deepestRendered = async () =>
      JSON.parse(
        await page.evaluate(`(() => {
        const rows = document.querySelectorAll('[data-testid="viewer-scroller"] .file-preview__row');
        const last = rows[rows.length - 1];
        const m = last ? /viewer-line-(\\d+)/.exec(last.getAttribute("data-testid") || "") : null;
        return JSON.stringify(m ? Number(m[1]) : -1);
      })()`),
      ) as number;
    let hops = 0;
    while ((await deepestRendered()) < SOURCE_LINES - 200 && hops < 40) {
      hops += 1;
      await page.evaluate(`(() => {
        const el = document.querySelector('[data-testid="viewer-scroller"]');
        el.scrollTop = el.scrollHeight;
        el.dispatchEvent(new Event("scroll"));
      })()`);
      await new Promise((r) => setTimeout(r, 250));
    }
    expect(await deepestRendered(), `deep windows render deep lines (hops=${hops})`).toBeGreaterThan(
      SOURCE_LINES - 200,
    );

    // Honest position percentage appears in the meta line.
    const stats = (await page.getByTestId("viewer-stats").textContent()) ?? "";
    expect(stats).toMatch(/\d+%/);

    // Wrap toggles the scroller's layout class.
    await page.getByTestId("viewer-wrap-toggle").click();
    await expect(page.getByTestId("viewer-scroller")).toHaveClass(/file-preview__scroller--wrap/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page.getByTestId("viewer-wrap-toggle").click();

    await page.keyboard.press("F3");
    await expect(page.getByTestId("viewer-overlay")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  });

  test("Ctrl+Q: wheel-deep preview, cursor burst without stale frames, restart handoff", async ({
    tauriPage,
  }) => {
    test.setTimeout(120_000);
    if (!desktop || !fixture) throw new Error("no desktop");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    // Cursor on the big file, then enable quick-view.
    await page
      .locator(`[data-testid="pane-left-rows"] .row[aria-label=${JSON.stringify("big-source.js")}]`)
      .click();
    await page.keyboard.press("Control+Q");
    await page.keyboard.up("Control");
    await expect(page.getByTestId("quick-view")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page.getByTestId("quick-view-path")).toContainText("big-source.js", {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(page.getByTestId("quick-view-line-0")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });

    // Wheel-scroll the preview deep; keyboard focus stays with the pane.
    await page.evaluate(`(() => {
      const el = document.querySelector('[data-testid="quick-view-scroller"]');
      el.scrollTop = 60 * 20;
      el.dispatchEvent(new Event("scroll"));
    })()`);
    await expect
      .poll(
        async () =>
          JSON.parse(
            await page.evaluate(`(() => {
          const rows = document.querySelectorAll('[data-testid="quick-view-scroller"] .file-preview__row');
          const last = rows[rows.length - 1];
          const m = last ? /quick-view-line-(\\d+)/.exec(last.getAttribute("data-testid") || "") : null;
          return JSON.stringify(m ? Number(m[1]) : -1);
        })()`),
          ),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toBeGreaterThan(60);

    // Cursor burst: several rapid Downs; the preview settles on the final
    // cursor file and never re-paints an earlier one afterwards.
    for (let i = 0; i < 4; i++) {
      await page.keyboard.press("ArrowDown");
    }
    await expect
      .poll(
        async () => ((await page.getByTestId("quick-view-path").textContent()) ?? "").trim(),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .not.toContain("big-source.js");
    const settled = ((await page.getByTestId("quick-view-path").textContent()) ?? "").trim();
    await new Promise((r) => setTimeout(r, 1_000));
    const after = ((await page.getByTestId("quick-view-path").textContent()) ?? "").trim();
    expect(after, "no stale frame after settling").toBe(settled);

    // Restart with the same isolated stores at the END of this test — the
    // next test attaches fresh and asserts persistence.
    const kept = desktop.fixture;
    await stopDesktop(desktop.process);
    desktop = undefined;
    desktop = await startDesktopWithFixture(kept);
  });

  test("restart restores quick-view enablement from the session store", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("the serial restart did not complete");
    const page = await tauriPage.waitForWindow((w) => w.label === "main" || w.visible, {
      timeout: 30_000,
    });
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);

    await expect(
      page.getByTestId("quick-view"),
      "restored session renders the quick-view pane without any toggle",
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    // Toggle off restores the listing (leave a clean state behind).
    await page.keyboard.press("Control+Q");
    await page.keyboard.up("Control");
    await expect(page.getByTestId("quick-view")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  });
});
