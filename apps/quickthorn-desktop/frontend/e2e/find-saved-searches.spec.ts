/**
 * Expanded Find, F11 — saved searches and recent drafts, in the real product
 * (workspace-find-redesign task 7.8).
 *
 * Spec: openspec/changes/workspace-find-redesign `desktop-find` ("Saved/recent
 * criteria SHALL be accessible without replacing results; load SHALL only
 * populate the draft. Save/rename/delete/reset and history clear/disable SHALL
 * report actual outcomes") and `find-files` (saved-search round trip).
 *
 * Every assertion pairs what the page says with what happened: core's own
 * FindStatus (the search session/total a Load, rename or delete must not
 * disturb) and the saved-searches file the app writes (isolated per fixture
 * through QUICKTHORN_SAVED_SEARCHES_FILE, see helpers/app.ts).
 *
 * Linux / WebKitGTK only, like every native spec here (see e2e/README.md).
 * The same scenarios were driven on Windows / WebView2 by
 * design/workspace-refresh/evidence/workspace-find-redesign/native-acceptance/.
 */
import { mkdir, readFile, rm, rmdir, writeFile } from "node:fs/promises";

import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  ASSERT_TIMEOUT_MS,
  ATTACH_TIMEOUT_MS,
  attachMainWindow,
  createFindFixture,
  FindDriver,
  TXT_UNDER_ROOT,
  type FindFixture,
  type StoredSearch,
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

/** The saved searches on disk, in stored order (empty before the first save). */
async function stored(): Promise<StoredSearch[]> {
  try {
    const document = JSON.parse(await readFile(fixture.savedFile, "utf8")) as { searches?: StoredSearch[] };
    return document.searches ?? [];
  } catch {
    return [];
  }
}

async function storedNames(): Promise<string[]> {
  return (await stored()).map((entry) => entry.name).sort();
}

test.describe("expanded find: saved searches and recent drafts (F11)", () => {
  test.use({ mode: "tauri" });
  test.describe.configure({ mode: "serial" });

  test.beforeEach(async () => {
    // Each scenario starts from an empty store; the app reads it on demand.
    await rm(fixture.savedFile, { force: true, recursive: true });
    await rm(fixture.recentFile, { force: true });
  });

  test("Save reports success only once it is on disk; Load fills the draft and starts nothing", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.txt" });
    const searched = await find.status();
    expect(searched.total, "the fixture's .txt files").toBe(TXT_UNDER_ROOT.length);

    await test.step("Save writes the criteria and leaves the search alone", async () => {
      await find.goto("saved");
      await find.tid("find-saved-name").fill("Text files");
      await find.tid("find-saved-save").click();
      await find.waitFeedback("success", /Saved/);

      const entries = await stored();
      expect(entries.map((entry) => entry.name)).toEqual(["Text files"]);
      expect(entries[0]?.criteria.name, "the stored pattern").toBe("*.txt");
      const after = await find.status();
      expect(after.session, "saving is not a search").toBe(searched.session);
      expect(after.total).toBe(searched.total);
    });

    await test.step("a different search replaces the visible results", async () => {
      await find.goto("search");
      await find.search({ name: "*.md" });
      expect((await find.status()).total, "one markdown file").toBe(1);
    });

    await test.step("Load fills the draft only — no new search, results and label stay", async () => {
      const before = await find.status();
      await find.goto("saved");
      await find.savedRow("Text files").locator('[data-testid="find-saved-load"]').click();
      await expect(find.tid("find-draft-notice")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      await expect(find.tid("find-name-input")).toHaveValue("*.txt");
      const loaded = await find.status();
      expect(loaded.session, "Load must not start a search").toBe(before.session);
      expect(loaded.total).toBe(before.total);
      expect(await find.rowCount(), "still the markdown search's row").toBe(1);
      await expect(find.tid("find-draft-changed"), "the label says the draft differs").toBeVisible();
    });

    await test.step("an explicit Search runs the loaded criteria", async () => {
      const before = await find.status();
      await find.tid("find-start").click();
      await find.waitIdle();
      const ran = await find.status();
      expect(ran.session, "Search starts a new session").not.toBe(before.session);
      expect(ran.total).toBe(TXT_UNDER_ROOT.length);
    });
  });

  test("a duplicate name is refused until Overwrite; a rename onto another name is refused", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.txt" });
    await find.goto("saved");
    await find.tid("find-saved-name").fill("Text files");
    await find.tid("find-saved-save").click();
    await find.waitFeedback("success");

    await test.step("Rename changes the stored name and nothing else", async () => {
      const row = find.savedRow("Text files");
      await row.locator('[data-testid="find-saved-rename"]').click();
      await row.locator('[data-testid="find-saved-rename-input"]').fill("Docs");
      await row.locator('[data-testid="find-saved-rename-confirm"]').click();
      await find.waitFeedback("success", /Docs/);
      const entries = await stored();
      expect(entries.map((entry) => entry.name)).toEqual(["Docs"]);
      expect(entries[0]?.criteria.name).toBe("*.txt");
    });

    await test.step("saving under an existing name (any case) is refused and changes nothing", async () => {
      await find.goto("search");
      await find.search({ name: "*.rs" });
      await find.goto("saved");
      await find.tid("find-saved-name").fill("docs");
      await find.tid("find-saved-save").click();
      const message = await find.waitFeedback("error");
      expect(message).toMatch(/already exists/i);
      const entries = await stored();
      expect(entries.map((entry) => entry.name)).toEqual(["Docs"]);
      expect(entries[0]?.criteria.name, "the stored search is untouched").toBe("*.txt");
      await expect(find.tid("find-saved-name")).toHaveValue("docs");
      await expect(find.tid("find-saved-overwrite"), "an explicit Overwrite is offered").toBeVisible();
    });

    await test.step("Overwrite replaces it, on request only", async () => {
      await find.tid("find-saved-overwrite").click();
      await find.waitFeedback("success", /eplaced/);
      const entries = await stored();
      expect(entries).toHaveLength(1);
      expect(entries[0]?.criteria.name, "now the *.rs search").toBe("*.rs");
    });

    await test.step("a rename onto another saved name is refused; both remain", async () => {
      await find.tid("find-saved-name").fill("Other");
      await find.tid("find-saved-save").click();
      await find.waitFeedback("success");
      const row = find.savedRow("Other");
      await row.locator('[data-testid="find-saved-rename"]').click();
      await row.locator('[data-testid="find-saved-rename-input"]').fill("DOCS");
      await row.locator('[data-testid="find-saved-rename-confirm"]').click();
      expect(await find.waitFeedback("error")).toMatch(/already exists/i);
      expect(await storedNames()).toHaveLength(2);
      expect(new Set((await storedNames()).map((name) => name.toLowerCase()))).toEqual(new Set(["docs", "other"]));
    });
  });

  test("a failed write keeps the typed name, the draft and the store; the same Save works once fixed", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.rs" });
    await find.goto("saved");
    await find.tid("find-saved-name").fill("First");
    await find.tid("find-saved-save").click();
    await find.waitFeedback("success");
    const good = await readFile(fixture.savedFile, "utf8");
    const before = await find.status();

    // Block the store path: the file becomes a directory, so no write can land.
    await rm(fixture.savedFile, { force: true });
    await mkdir(fixture.savedFile);
    await find.tid("find-saved-name").fill("Will fail");
    await find.tid("find-saved-save").click();
    const message = await find.waitFeedback("error");
    expect(message, "a failed write is never reported as saved").not.toMatch(/^saved/i);
    await expect(find.tid("find-saved-name"), "the typed name survives").toHaveValue("Will fail");
    await expect(find.tid("find-name-input"), "the criteria draft survives").toHaveValue("*.rs");
    expect((await find.status()).session, "the search is unchanged").toBe(before.session);

    // Fix the cause: the very same Save now succeeds.
    await rmdir(fixture.savedFile);
    await writeFile(fixture.savedFile, good);
    await find.tid("find-saved-save").click();
    await find.waitFeedback("success");
    expect(await storedNames()).toEqual(["First", "Will fail"]);
  });

  test("Delete asks first, Keep changes nothing, Delete removes it and never touches the search", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.search({ name: "*.txt" });
    await find.goto("saved");
    for (const name of ["Keep me", "Drop me"]) {
      await find.tid("find-saved-name").fill(name);
      await find.tid("find-saved-save").click();
      await find.waitFeedback("success", new RegExp(name));
    }
    expect(await storedNames()).toEqual(["Drop me", "Keep me"]);
    const before = await find.status();

    const row = find.savedRow("Drop me");
    await row.locator('[data-testid="find-saved-delete"]').click();
    await row.locator('[data-testid="find-saved-delete-cancel"]').click();
    expect(await storedNames(), "Keep changes nothing").toEqual(["Drop me", "Keep me"]);

    await row.locator('[data-testid="find-saved-delete"]').click();
    await row.locator('[data-testid="find-saved-delete-confirm"]').click();
    await find.waitFeedback("success", /eleted/);
    expect(await storedNames()).toEqual(["Keep me"]);
    const after = await find.status();
    expect(after.session, "Delete did not touch the search").toBe(before.session);
    expect(after.total).toBe(before.total);
  });

  test("recent searches are off by default, opt-in, load as a draft only, and clear", async ({ tauriPage }) => {
    test.setTimeout(180_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start (beforeAll failed)");
    const find = new FindDriver(await attachMainWindow(tauriPage));

    await find.open();
    await find.reset();
    await find.goto("saved");
    await expect(find.tid("find-recent-off"), "off by default, saying how to turn it on").toBeVisible();
    await find.goto("search");
    await find.search({ name: "not-recorded-*.txt" });
    await expect
      .poll(async () => (await readFile(fixture.recentFile, "utf8").catch(() => "")).includes("not-recorded"), {
        timeout: 3_000,
      })
      .toBe(false);

    await find.goto("saved");
    await find.tid("find-recent-enable").click();
    await expect(find.tid("find-recent-empty")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await find.goto("search");
    await find.search({ name: "recent-probe-*.txt" });
    await find.goto("saved");
    await expect(find.tid("find-recent-row").first()).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(await find.text("find-recent-list")).toContain("recent-probe-*.txt");
    expect(await readFile(fixture.recentFile, "utf8"), "the history is on disk once recording is on").toContain(
      "recent-probe",
    );

    const before = await find.status();
    await find.tid("find-recent-row").first().locator('[data-testid="find-recent-load"]').click();
    await expect(find.tid("find-name-input")).toHaveValue("recent-probe-*.txt");
    expect((await find.status()).session, "loading a recent search starts nothing").toBe(before.session);

    await find.goto("saved");
    await find.tid("find-recent-clear").click();
    await expect(find.tid("find-recent-empty")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(await readFile(fixture.recentFile, "utf8").catch(() => ""), "Clear history empties the file").not.toContain(
      "recent-probe",
    );

    await find.tid("find-recent-disable").click();
    await expect(find.tid("find-recent-off"), "recording is off again").toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  });
});
