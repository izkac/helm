/**
 * Expanded Find, F13–F15 plus validation and refinement, in the real product
 * (workspace-find-redesign task 7.8).
 *
 * - F13 folder exclusions prune the walk: excluded folders are never listed
 *   (core counts them, hits come from nowhere inside them) and intentional
 *   exclusions do not make the search "incomplete".
 * - F14 several search folders, one of them inside another: every file is
 *   listed once, the header says "N folders", and a missing folder fails alone
 *   without turning the rest into a false "Complete".
 * - F15 skipped coverage: binary / non-UTF-8 files a content search could not
 *   read are counted by reason, never hits, and their details page in bounded
 *   pages; a name-only search over the same files skips nothing.
 * - An invalid date range and an invalid regex land on the field that owns
 *   them, start nothing and keep the earlier results.
 * - A refinement no collected match fits offers Clear result filter and never
 *   starts another walk.
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find`, `find-files`.
 * Domain outcomes come from core's own FindStatus / FindResults / FindSkipped
 * (helpers/find.ts), not only from the page text.
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 * The same scenarios were driven on Windows / WebView2 by
 * design/workspace-refresh/evidence/workspace-find-redesign/native-acceptance/.
 */
import { join } from "node:path";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  attachMainWindow,
  BINARY_FILE_COUNT,
  createFindFixture,
  FindDriver,
  NEEDLE_UNDER_ROOT,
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

/** Core paths use `/`; so does the fixture's temp root on Linux. */
const under = (base: string, relative: string) => join(base, relative);

test.describe("expanded find: exclusions, roots, coverage, validation, refinement (F13–F15)", () => {
  test.use({ mode: "tauri" });
  test.describe.configure({ mode: "serial" });

  test("F13: excluded folders are pruned and counted, and do not make the search incomplete", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.goto("advanced");
    await find.tid("find-exclude-folders").fill("build; node_modules");
    await find.goto("search");
    await find.search({ name: "*.txt", root: fixture.root });

    const status = await find.status();
    const hits = await find.hits();
    const expected = TXT_UNDER_ROOT.filter((file) => !file.startsWith("build/") && !file.startsWith("node_modules/"));
    expect(status.total, "the .txt files outside the excluded folders").toBe(expected.length);
    expect([...hits].sort()).toEqual(expected.map((file) => under(fixture.root, file)).sort());
    expect(status.coverage.excluded_folders, "core counts the two folders it never listed").toBe(2);
    expect(status.coverage.complete, "an intentional exclusion is not a coverage gap").toBe(true);
    expect(await find.footer()).toMatch(/^Complete/);
    expect(await find.text("find-submitted-summary"), "the label names what was skipped").toContain("Skip folders: build; node_modules");
    expect(await find.text("find-advanced-toggle")).toMatch(/Advanced\W+1$/);

    // Without the exclusion every .txt file comes back and nothing counts as excluded.
    await find.goto("advanced");
    await find.tid("find-exclude-folders").fill("");
    await find.goto("search");
    await find.search({ name: "*.txt" });
    const all = await find.status();
    expect(all.total).toBe(TXT_UNDER_ROOT.length);
    expect(all.coverage.excluded_folders ?? 0).toBe(0);
  });

  test("F14: several folders (one inside another) list each file once; a missing folder fails alone", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.tid("find-name-input").fill("*.txt");
    await find.page.selectOption('[data-testid="find-scope"]', "custom");
    for (const folder of [under(fixture.root, "docs"), under(fixture.root, "docs/sub"), fixture.extra]) {
      await find.addRoot(folder);
    }
    expect(await find.text("find-roots-count")).toBe("3 folders");
    const notes = (await find.page.evaluate(
      `Array.from(document.querySelectorAll('[data-testid="find-loaded-roots"] > li'), (row) => row.querySelector('[data-testid="find-root-note"]')?.textContent ?? "")`,
    )) as string[];
    expect(notes[1], "the folder inside another is flagged").toMatch(/inside/i);

    await find.tid("find-start").click();
    await find.waitIdle();
    const status = await find.status();
    const hits = await find.hits();
    const expected = [
      under(fixture.root, "docs/guide.txt"),
      under(fixture.root, "docs/sub/deep.txt"),
      under(fixture.extra, "other.txt"),
      under(fixture.extra, "nested/deep2.txt"),
    ];
    expect(status.total, "each file once, though docs/sub is listed twice").toBe(expected.length);
    expect([...hits].sort()).toEqual([...expected].sort());
    expect(status.query.roots ?? []).toHaveLength(3);
    expect(await find.text("find-submitted-location"), "the results header names the count").toBe("3 folders");
    expect(((await find.tid("find-submitted-location").getAttribute("title")) ?? "").split("\n")).toHaveLength(3);

    await test.step("a missing folder fails alone and the rest are never called complete", async () => {
      await find.addRoot(under(fixture.isolation, "no-such-folder"));
      await find.tid("find-start").click();
      await find.waitIdle();
      const partial = await find.status();
      const failed = (partial.coverage.roots ?? []).filter((root: { state: string }) => root.state === "failed");
      expect(failed, "exactly the missing folder failed").toHaveLength(1);
      expect(partial.total, "the other folders still gave their files").toBe(expected.length);
      expect(partial.coverage.complete).toBe(false);
      expect(await find.footer(), "no plain Complete").not.toMatch(/^Complete · /);
      expect(await find.text("find-coverage")).toContain("1 search folder failed");
    });
  });

  test("F15: skipped files are counted by reason, never hits, and their details page", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "", content: "needle", root: fixture.root });
    const status = await find.status();
    const hits = await find.hits();
    expect([...hits].sort(), "only readable text files with the needle are hits").toEqual(
      NEEDLE_UNDER_ROOT.map((file) => under(fixture.root, file)).sort(),
    );
    expect(status.coverage.skipped_binary, "the NUL-byte files").toBe(BINARY_FILE_COUNT);
    expect(status.coverage.skipped_invalid_encoding, "the non-UTF-8 file").toBe(1);
    expect(status.coverage.complete).toBe(false);
    expect(await find.footer()).toMatch(/^Finished, some items skipped/);
    const note = await find.text("find-coverage");
    expect(note).toContain(`${BINARY_FILE_COUNT} binary`);
    expect(note).toContain("not UTF-8 text");

    await find.tid("find-skipped-toggle").click();
    await expect(find.tid("find-skipped-more")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const total = BINARY_FILE_COUNT + 1;
    const firstPage = (await find.query({ FindSkipped: { session: status.session, offset: 0, len: 50 } })).FindSkipped;
    expect(firstPage.total, "core reports every skipped item").toBe(total);
    expect(firstPage.entries, "a bounded first page").toHaveLength(50);
    await find.tid("find-skipped-more").click();
    await find.page.waitForFunction(
      `document.querySelectorAll('[data-testid="find-skipped"] li').length === ${total}`,
      ASSERT_TIMEOUT_MS,
    );
    const reasons = (await find.page.evaluate(
      `Array.from(document.querySelectorAll('[data-testid="find-skipped"] li'), (li) => li.textContent ?? "")`,
    )) as string[];
    expect(reasons.filter((line) => line.endsWith("binary"))).toHaveLength(BINARY_FILE_COUNT);
    expect(reasons.filter((line) => line.endsWith("not UTF-8 text"))).toHaveLength(1);
    expect(await find.rowCount(), "the results stay while details page").toBe(hits.length);

    // A name-only search over the same binaries never reads them, so skips nothing.
    await find.tid("find-skipped-toggle").click();
    await find.search({ name: "*.bin", content: "", root: fixture.root });
    const nameOnly = await find.status();
    expect(nameOnly.total).toBe(BINARY_FILE_COUNT);
    expect(nameOnly.coverage.skipped_binary ?? 0).toBe(0);
    expect(nameOnly.coverage.complete).toBe(true);
  });

  test("an invalid date range and invalid regexes land on their fields and keep the results", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.txt", root: fixture.root });
    const before = await find.status();
    const rows = await find.rowCount();
    expect(rows).toBe(TXT_UNDER_ROOT.length);

    await test.step("a reversed date range focuses the end date", async () => {
      await find.goto("advanced");
      await find.page.selectOption('[data-testid="find-modified"]', "range");
      await find.tid("find-modified-from").fill("2026-03-10");
      await find.tid("find-modified-to").fill("2026-03-01");
      await find.goto("search");
      await find.tid("find-start").click();
      await expect(find.tid("find-modified-to")).toBeFocused({ timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-modified-error")).toHaveText("End date is before the start date");
      await expect(find.tid("find-modified-to")).toHaveAttribute("aria-invalid", "true");
      expect((await find.status()).session, "a refused draft never starts a search").toBe(before.session);
      expect(await find.rowCount()).toBe(rows);
      await find.goto("advanced");
      await find.page.selectOption('[data-testid="find-modified"]', "");
    });

    await test.step("an invalid name regex is reported on the name field", async () => {
      await find.tid("find-regex").check();
      await find.goto("search");
      await find.tid("find-name-input").fill("(unclosed");
      await find.tid("find-start").click();
      await expect(find.tid("find-name-error")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-name-input")).toBeFocused();
      expect((await find.status()).session, "the refused regex never replaced the search").toBe(before.session);
      expect(await find.rowCount()).toBe(rows);
    });

    await test.step("an invalid content regex is reported on the content field", async () => {
      await find.tid("find-name-input").fill("*.txt");
      await find.goto("advanced");
      await find.tid("find-name-mode-wildcard").check();
      await find.page.selectOption('[data-testid="find-content-mode"]', "regex");
      await find.goto("search");
      await find.tid("find-content-input").fill("(");
      await find.tid("find-start").click();
      await expect(find.tid("find-content-error")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-content-input")).toBeFocused();
      expect((await find.status()).session).toBe(before.session);
      expect(await find.rowCount()).toBe(rows);
    });
  });

  test("a refinement nothing fits offers Clear result filter and starts no new walk", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.txt", root: fixture.root });
    const searched = await find.status();

    await find.tid("find-refine-input").fill("zzz-no-such-name");
    await find.tid("find-refine-input").press("Enter");
    await expect(find.tid("find-refine-empty")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(await find.text("find-result-counts")).toBe(`0 of ${searched.total} matches`);
    expect(await find.footer(), "the search's own result stays").toMatch(/^Complete/);
    const view = (await find.query({ FindResults: { session: searched.session } })).FindResults;
    expect(view.filter).toBe("zzz-no-such-name");
    expect(view.filtered).toBe(0);
    expect(view.collected, "every collected match is still held").toBe(searched.total);
    expect((await find.status()).session, "refining is not another walk").toBe(searched.session);

    await find.tid("find-refine-empty-clear").click();
    await find.page.waitForFunction(
      `document.querySelectorAll('[data-testid="find-results"] [role="option"]').length === ${searched.total}`,
      ASSERT_TIMEOUT_MS,
    );
    expect((await find.query({ FindResults: { session: searched.session } })).FindResults.filter).toBe("");
  });
});
