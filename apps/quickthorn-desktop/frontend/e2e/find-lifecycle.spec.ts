/**
 * Find dialog lifecycle in the real product: Advanced keeps results; Stop,
 * hide and reopen; Show in pane; Close results on an INACTIVE pane; Discard
 * (workspace-find-redesign task 5.2).
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find` (Search /
 * Advanced / Saved pages; "Close, X, Escape and Alt+F7 hide the dialog and
 * leave the search running or finished, with a statusbar background status
 * offering Reopen and Stop"; "Stop keeps the partial results, labelled
 * Stopped"; "Show in pane feeds every collected match"; the fed pane's Edit
 * search and Close results; fed rows read "name · relative location"; fed
 * restrictions are explained; "Discard search asks first and says its
 * scope") and `find-files` ("Find results can be closed for one tab without
 * navigation"; the closed tab gets its own directory state back).
 *
 * Every step pairs what the page says with what core says: `FindStatus`
 * (outcome, session, total), `PaneChrome` (listing kind, filter, sort, path),
 * `ListWindow` (rows, selection, cursor, listing session identity) and
 * `TabHistory`, all through the webview's own `run_query` bridge. Expected
 * counts and names come from the generated fixture (helpers/find.ts), never
 * from a typed number.
 *
 * ## Harness limits
 *
 * Synthetic Escape does not run the native dialog's cancel under WebKitGTK,
 * so `hide("escape")` falls back to Alt+F7 there and records a
 * `harness-limit` annotation (see find-form-jump.spec.ts). The Windows CDP
 * drive `design/workspace-refresh/evidence/workspace-find-redesign/
 * native-acceptance/drive-find-lifecycle.cjs` presses the real Escape.
 *
 * The Stop / hide-while-running scenarios need a search that is still walking
 * when the click lands: they run a content search over a generated tree
 * (`createBulkTree`) and retry until one is caught, failing loudly if none
 * is. They never accept a search that had already finished.
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 */
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  attachMainWindow,
  BULK_NEEDLE,
  createBulkTree,
  createFindFixture,
  FindDriver,
  logicalPath,
  TXT_UNDER_ROOT,
  type BulkTree,
  type DirectoryState,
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

/** `relative/path/name.txt` → `[name.txt, relative/path]` (`.` for the root itself), as a fed row spells it. */
const asFedRow = (relative: string): [string, string] => {
  const cut = relative.lastIndexOf("/");
  return cut < 0 ? [relative, "."] : [relative.slice(cut + 1), relative.slice(0, cut)];
};

/** A directory state without the fields that legitimately differ between two reads. */
const withoutHistory = ({ history: _history, ...rest }: DirectoryState) => rest;

test.describe("desktop find lifecycle", () => {
  test.use({ mode: "tauri" });
  test.describe.configure({ mode: "serial" });

  test("Advanced edits the draft only: results, highlight and search survive the round trip", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const launch = await find.launchPath();

    const searched = await find.searchFresh({ name: "*.txt", root: launch });
    expect(searched.total, "the fixture's .txt files").toBe(TXT_UNDER_ROOT.length);
    const highlighted = await find.page.evaluate(
      `document.querySelector('[data-testid="find-results"] [aria-selected="true"]')?.getAttribute("data-testid") ?? null`,
    );
    expect(highlighted, "a hit is highlighted before Advanced opens").not.toBeNull();

    await test.step("Advanced criteria are a draft: they start no search and remove no result", async () => {
      await find.goto("advanced");
      await find.tid("find-exclude-folders").fill("build; node_modules");
      await expect(find.tid("find-start"), "the shared Search action stays reachable on Advanced").toBeVisible();
      await expect(find.tid("find-advanced-toggle")).toHaveText(/Advanced\D+1$/);
      const editing = await find.status();
      expect(editing.session, "editing criteria is not a search").toBe(searched.session);
      expect(editing.total).toBe(searched.total);
    });

    await test.step("back on Search the same results are shown, marked as differing from the draft", async () => {
      await find.goto("search");
      expect(await find.rowCount(), "every hit is still listed").toBe(TXT_UNDER_ROOT.length);
      expect(
        await find.page.evaluate(
          `document.querySelector('[data-testid="find-results"] [aria-selected="true"]')?.getAttribute("data-testid") ?? null`,
        ),
        "the highlighted hit survives",
      ).toBe(highlighted);
      await expect(find.tid("find-draft-changed")).toBeVisible();
      expect(await find.footer()).toMatch(/^Complete/);
    });

    await test.step("an explicit Search runs the Advanced criteria", async () => {
      await find.tid("find-start").click();
      await find.waitIdle();
      const after = await find.status();
      const kept = TXT_UNDER_ROOT.filter((relative) => !/^(build|node_modules)\//.test(relative));
      expect(after.session, "a new search").not.toBe(searched.session);
      expect(after.total, "the .txt files outside the excluded folders").toBe(kept.length);
      expect(after.coverage.excluded_folders, "the two excluded folders are counted, not silently skipped").toBe(2);
    });

    await find.goto("advanced");
    await find.tid("find-exclude-folders").fill("");
    await find.goto("search");
    await find.hide("x");
  });

  test("Stop keeps the partial results; Escape hides; the statusbar offers Reopen; Reopen shows Stopped", async ({
    tauriPage,
  }) => {
    test.setTimeout(420_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const bulk: BulkTree = await createBulkTree(fixture);
    const fields = { name: "", content: BULK_NEEDLE, root: logicalPath(bulk.root) };
    await find.open();
    await find.reset();

    let stopped: any;
    await test.step("Stop ends the walk, keeps what was found and says Stopped", async () => {
      stopped = await find.searchAndStop(fields);
      expect(stopped.outcome).toBe("stopped");
      expect(stopped.total, "a stopped search keeps its partial hits").toBeGreaterThan(0);
      expect(stopped.total, "and is partial: fewer than the tree holds").toBeLessThan(bulk.files);
      expect(await find.footer()).toMatch(/^Stopped/);
      expect(await find.searchButton(), "the action is Search again, not Stop").toBe("Search");
      expect(await find.rowCount(), "the partial results are listed").toBeGreaterThan(0);
      await expect(find.tid("find-feed"), "partial results can be shown in a pane").toBeEnabled();
    });

    await test.step("Escape hides without cancelling; the statusbar says Stopped and offers Reopen", async () => {
      await find.hide("escape");
      const line = await find.waitBackground(/Find: Stopped/);
      expect(line, "the statusbar carries the hit count").toContain(String(stopped.total));
      expect(await find.count("find-background-reopen")).toBe(1);
      expect(await find.count("find-background-stop"), "nothing runs, so no Stop").toBe(0);
      const hidden = await find.status();
      expect(hidden.session, "hiding kept the same search").toBe(stopped.session);
      expect(hidden.outcome).toBe("stopped");
      expect(hidden.total).toBe(stopped.total);
    });

    await test.step("Reopen shows the same Stopped search with its results and criteria", async () => {
      await find.reopen();
      expect(await find.footer()).toMatch(/^Stopped/);
      expect(await find.rowCount()).toBeGreaterThan(0);
      expect(await find.tid("find-content-input").inputValue()).toBe(BULK_NEEDLE);
      expect(await find.background(), "no background line while the dialog shows").toBeNull();
      // Alt+F7 hides and reopens the same way.
      await find.hide("altf7");
      await find.open();
      expect(await find.footer()).toMatch(/^Stopped/);
    });

    await test.step("Show in pane feeds every collected match, then Close results returns the folder", async () => {
      const side = await find.activeSide();
      const tab = await find.tabOf(side);
      const before = await find.directoryState(side);
      await find.feed();
      const chrome = await find.chrome(tab);
      expect(chrome.listing_kind).toBe("find_results");
      expect(chrome.find_results.total, "the pane names the stopped search's hits").toBe(stopped.total);
      expect((await find.listWindow(tab, 1)).total, "the pane holds all collected matches, not one page").toBe(
        stopped.total,
      );
      await find.closeResults(side, tab);
      const after = await find.directoryState(side);
      expect(withoutHistory(after)).toEqual(withoutHistory(before));
      expect((await find.status()).outcome, "closing results leaves the search as it was").toBe("stopped");
    });

    await test.step("hiding while the walk runs keeps it running; Stop from the statusbar stops it", async () => {
      let caught = false;
      for (let attempt = 1; attempt <= 6 && !caught; attempt += 1) {
        await find.open();
        await find.search(fields, false);
        if (!(await find.waitRunning())) continue;
        await find.hide("escape");
        caught = !(await find.status()).complete;
      }
      expect(caught, "no attempt hid the dialog while the search still ran: make the bulk tree bigger").toBe(true);

      const running = await find.waitBackground(/Find: Searching/);
      expect(running).toMatch(/hit/);
      await expect(find.tid("find-background-stop"), "a running hidden search offers Stop").toBeVisible();
      await find.tid("find-background-stop").click();
      await find.waitBackground(/Find: Stopped/);
      expect(await find.count("find-background-stop"), "Stop goes away once it stopped").toBe(0);
      const status = await find.status();
      expect(status.outcome, "core stopped the walk").toBe("stopped");
      expect(status.total).toBeGreaterThan(0);

      await find.reopen();
      expect(await find.footer(), "the reopened dialog says Stopped").toMatch(/^Stopped/);
      await find.hide("x");
    });
  });

  test("Close results on the INACTIVE pane restores exactly that tab; the active pane and the search are untouched", async ({
    tauriPage,
  }) => {
    test.setTimeout(240_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const launch = await find.launchPath();

    // The right pane gets directory state worth keeping: a subfolder (history), a
    // sort, a filter, one selected row and the cursor on the last row. Left stays put.
    const rightBefore = await find.prepareDirectory("right", `${launch}/docs`, "e");
    const rightTab = rightBefore.tab;
    const leftBefore = await find.directoryState("left");

    const searched = await find.searchFresh({ name: "*.txt", root: launch });
    expect(searched.total).toBe(TXT_UNDER_ROOT.length);

    await test.step("Show in pane feeds the active (right) pane", async () => {
      await find.feed();
      await expect(find.paneStrip("right")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      expect(await find.count("pane-left-find-strip"), "only the fed pane has the strip").toBe(0);
      const chrome = await find.chrome(rightTab);
      expect(chrome.listing_kind).toBe("find_results");
      expect(chrome.find_results.total, "core names every hit").toBe(searched.total);
      expect(chrome.path, "the real folder stays underneath").toBe(rightBefore.path);
    });

    await test.step("the fed pane reads name · relative location, and explains what is off", async () => {
      const fed = await find.fedRows("right");
      const want = TXT_UNDER_ROOT.map(asFedRow);
      const key = (row: [string, string]) => `${row[1]}/${row[0]}`;
      expect(fed.map(key).sort(), "one row per hit, each with its location under the search root").toEqual(
        want.map(key).sort(),
      );
      expect(await find.text("pane-right-find-location")).toContain("Searched in");
      expect(await find.text("pane-right-find-restrictions")).toMatch(/off for find results.*Close results/);
      await expect(find.tid("pane-right-find-close")).toHaveAttribute("title", "Close find results");
      await expect(find.tid("pane-right-find-close")).toContainText("Close results");
      await expect(find.tid("pane-right-find-edit")).toContainText("Edit search");
    });

    await test.step("the LEFT pane becomes the active one, so the fed pane is inactive", async () => {
      await find.activateSide("left");
      expect(await find.activeSide()).toBe("left");
    });

    const workspaceBefore = await find.workspace();
    await test.step("Close results on the inactive pane returns that tab to its directory", async () => {
      await find.closeResults("right", rightTab);
      await expect(find.paneStrip("right")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    });

    await test.step("only that tab changed: the active pane, tabs and left listing are exactly as before", async () => {
      const workspaceAfter = await find.workspace();
      expect(workspaceAfter.active_side, "closing results must not move focus to the fed pane").toBe(
        workspaceBefore.active_side,
      );
      expect(workspaceAfter.left.active_tab).toBe(workspaceBefore.left.active_tab);
      expect(workspaceAfter.right.active_tab, "the same tab is shown, not closed or replaced").toBe(rightTab);
      expect(workspaceAfter.right.tabs.map((tab: any) => tab.tab)).toEqual(
        workspaceBefore.right.tabs.map((tab: any) => tab.tab),
      );
      expect(withoutHistory(await find.directoryState("left"))).toEqual(withoutHistory(leftBefore));
    });

    await test.step("the right tab has its own state back: session, path, rows, selection, cursor, filter, sort, history", async () => {
      const after = await find.directoryState("right");
      expect(after.listingKind).toBe("directory");
      expect(withoutHistory(after), "the same listing session and view state, not a fresh listing").toEqual(
        withoutHistory(rightBefore),
      );
      // `Query::TabHistory` names the active tab, so look at it last, once the tab is active.
      await find.activateSide("right");
      expect((await find.directoryState("right")).history, "back/forward stacks").toEqual(rightBefore.history);
      await find.activateSide("left");
    });

    await test.step("the search is still queryable and the dialog still has it", async () => {
      const status = await find.status();
      expect(status.session, "closing results did not end or replace the search").toBe(searched.session);
      expect(status.total).toBe(searched.total);
      expect((await find.hits()).length).toBe(searched.total);
      await find.open();
      expect(await find.rowCount(), "the results are still in the dialog").toBe(searched.total);
      await find.hide("x");
    });
  });

  test("Edit search reopens the dialog on its results; Discard asks first and says its scope", async ({ tauriPage }) => {
    test.setTimeout(240_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));
    const launch = await find.launchPath();

    const before = await find.prepareDirectory("right", `${launch}/docs`, "e");
    const searched = await find.searchFresh({ name: "*.txt", root: launch });
    await find.feed();
    await expect(find.paneStrip("right")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    await test.step("Edit search shows the dialog again on the Search page with the same results", async () => {
      await find.tid("pane-right-find-edit").click();
      await expect(find.tid("find-overlay")).toBeVisible({ timeout: 15_000 });
      await expect(find.tid("find-tab-search")).toHaveAttribute("aria-selected", "true");
      expect(await find.rowCount()).toBe(searched.total);
      expect((await find.status()).session).toBe(searched.session);
      expect((await find.chrome(before.tab)).listing_kind, "the pane stays fed while the dialog is open").toBe(
        "find_results",
      );
    });

    await test.step("Discard search asks first, names the scope, and Keep changes nothing", async () => {
      await find.tid("find-discard").click();
      await expect(find.tid("find-discard-confirmation")).toBeVisible();
      expect(await find.text("find-discard-confirmation")).toMatch(/every pane/i);
      expect(await find.text("find-discard-confirmation")).toMatch(/criteria stay/i);
      await find.tid("find-discard-keep").click();
      await expect(find.tid("find-discard-confirmation")).toHaveCount(0);
      expect((await find.status()).session, "Keep is a no-op").toBe(searched.session);
      expect((await find.chrome(before.tab)).listing_kind).toBe("find_results");
    });

    await test.step("confirming removes the search and returns every fed pane to its folder", async () => {
      await find.tid("find-discard").click();
      await find.tid("find-discard-confirm").click();
      await expect(find.tid("find-discarded")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect
        .poll(async () => (await find.chrome(before.tab)).listing_kind, { timeout: ASSERT_TIMEOUT_MS })
        .toBe("directory");
      await expect(find.paneStrip("right")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
      expect(await find.tid("find-name-input").inputValue(), "the criteria stay").toBe("*.txt");
      await find.hide("x");
      const after = await find.directoryState("right");
      expect(withoutHistory(after), "the pane's own directory state is intact").toEqual(withoutHistory(before));
    });
  });
});
