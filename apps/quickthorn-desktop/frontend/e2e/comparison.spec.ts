import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { createSmokeFixture } from "./helpers/fixture.ts";

const payload = "sync fixture bytes";
let desktop: RunningDesktop | undefined;
let left = "";
let right = "";

// The page fixture attaches to a running app, so the app starts first.
test.beforeAll(async () => {
  const fixture = await createSmokeFixture();
  left = join(fixture.root, "left");
  right = join(fixture.root, "right");
  await mkdir(left);
  await mkdir(right);
  await writeFile(join(left, "content.txt"), "left version\n");
  await writeFile(join(right, "content.txt"), "right version\n");
  await writeFile(join(left, "one-way.txt"), payload);
  for (let i = 0; i < 110; i++) {
    const name = `sample-${i}`;
    await mkdir(join(left, name));
    await mkdir(join(right, name));
  }
  await mkdir(join(left, "z-conflict"));
  await writeFile(join(right, "z-conflict"), "keep");
  desktop = await startDesktopWithFixture(fixture);
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test("opens comparisons from Commands and copies only after the displayed plan is approved", async ({ tauriPage }) => {
  test.setTimeout(120_000);
  const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible);
  const rows = (side: "left" | "right") => page.getByTestId(`pane-${side}-rows`);
  const row = (side: "left" | "right", name: string) => rows(side).locator(`.row[aria-label="${name}"]`);
  const run = async (title: string) => {
    await page.keyboard.press("Control+P");
    const palette = page.locator('dialog[aria-label="Command palette"]');
    await expect(palette).toBeVisible();
    await page.keyboard.type(title);
    await expect(palette.locator(".shell-overlay__row--active")).toContainText(title);
    await page.keyboard.press("Enter");
  };

  const enter = async (side: "left" | "right") => {
    await row(side, side).click();
    await page.keyboard.press("Enter");
    // Files come after the 110 folders, below the rows drawn at first.
    await expect(row(side, "sample-0")).toBeVisible();
    await page.keyboard.press("End");
    await expect(row(side, "content.txt")).toBeVisible();
    await row(side, "content.txt").click();
  };
  await enter("left");
  await page.keyboard.press("Tab");
  await expect(page.locator('.pane[data-side="right"][data-active="true"]')).toBeVisible();
  await enter("right");
  await page.keyboard.press("Tab");
  await expect(page.locator('.pane[data-side="left"][data-active="true"]')).toBeVisible();
  await run("Compare Files by Content");
  const diff = page.locator('dialog[aria-label="Compare Files by Content"]');
  await expect(diff).toContainText("left version");
  await expect(diff).toContainText("right version");
  const aligned = await page.evaluate(`(() => {
    const window = document.querySelector("dialog[open] .comparison-window")?.getBoundingClientRect();
    const right = document.querySelector("dialog[open] .comparison-diff tbody td:nth-child(4) code")?.getBoundingClientRect();
    return !!(window && right && right.left >= window.left && right.right <= window.right);
  })()`);
  expect(aligned).toBe(true);
  await diff.getByTestId("comparison-close").click();
  await expect(rows("left")).toBeFocused();

  await run("Compare Directory Trees");
  const sync = page.locator('dialog[aria-label="Synchronize Directories"]');
  await expect(sync.getByTestId("sync-preview")).toBeEnabled();
  const list = sync.locator(".comparison-window");
  await list.focus();
  await page.keyboard.press("End");
  await expect(list).toContainText("z-conflict");
  await expect(list.locator("tr.sync-row")).toHaveCount(96);
  await sync.locator('button[aria-label="Issues"]').click();
  await expect(list.locator("tr.sync-row")).toHaveCount(1);
  await expect(list).toContainText("Type conflict");
  await sync.locator('button[aria-label="All"]').click();
  const pair = sync.locator('.comparison-sync tbody tr:has(select[aria-label="Action for one-way.txt"])');
  await expect(pair.locator("td").nth(0)).toContainText("one-way.txt");
  await expect(pair.locator("td").nth(1)).toContainText("Left only");
  await expect(pair.locator("td").nth(2)).toContainText("Not on right");
  const action = pair.locator("select");
  // The select lies see-through over its label, which `selectOption` takes for hidden.
  const chooseAction = (value: string) => page.evaluate(`(() => {
    const select = document.querySelector('select[aria-label="Action for one-way.txt"]');
    select.value = ${JSON.stringify(value)};
    select.dispatchEvent(new Event("change", { bubbles: true }));
  })()`);
  await expect(action).toHaveValue("copy_left_to_right");
  await chooseAction("skip");
  await expect(action).toHaveValue("skip");
  await chooseAction("automatic");
  await expect(action).toHaveValue("copy_left_to_right");
  await expect(sync.getByTestId("sync-approve")).toHaveCount(0);
  await sync.getByTestId("sync-preview").click();
  const approval = sync.getByTestId("sync-approve");
  await expect(approval).toBeVisible();
  await expect(sync).toContainText("Copy 1");
  await expect(readFile(join(right, "one-way.txt"), "utf8")).rejects.toMatchObject({ code: "ENOENT" });
  await approval.click();
  await expect.poll(() => readFile(join(right, "one-way.txt"), "utf8").catch(() => "")).toBe(payload);
});
