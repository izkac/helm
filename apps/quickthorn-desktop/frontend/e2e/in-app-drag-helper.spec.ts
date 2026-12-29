import { readdir } from "node:fs/promises";
import { resolve } from "node:path";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import {
  beginInAppDrag,
  endInAppDrag,
  exactRowId,
  navigatePaneToChild,
} from "./helpers/drag.ts";
import { createDragDropFixture, type DragDropFixture } from "./helpers/fixture.ts";

let desktop: RunningDesktop | undefined;
let fixture: DragDropFixture | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  fixture = await createDragDropFixture();
  desktop = await startDesktopWithFixture(fixture);
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
});

test("the reusable lifecycle reaches production drag feedback without filesystem shortcuts", async ({
  tauriPage,
}) => {
  test.setTimeout(90_000);
  if (!fixture) throw new Error("drag fixture did not start");
  const page = await tauriPage.waitForWindow((window) => window.label === "main" || window.visible, {
    timeout: 30_000,
  });
  await page.waitForSelector('[data-testid="pane-left"]', 30_000);
  await navigatePaneToChild(page, "right", fixture.destinationName, fixture.destinationDir);

  const sourceId = await exactRowId(page, "left", fixture.sourceFiles[0]!.name);
  const destinationBefore = await readdir(fixture.destinationDir);

  await beginInAppDrag(page, `#${sourceId}`, '[data-testid="pane-right"]');
  await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "true");
  await expect(page.getByTestId("pane-right-drop-feedback")).toHaveText("Copy");
  await endInAppDrag(page);
  await expect(page.getByTestId("pane-right")).toHaveAttribute("data-drag-target", "false");
  expect(await readdir(fixture.destinationDir)).toEqual(destinationBefore);
});
