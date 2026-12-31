import { join } from "node:path";
import { rm } from "node:fs/promises";
import { test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { driveFolderTree, folderTreeFixture } from "./folder-tree-webview2.mjs";

let desktop: RunningDesktop | undefined;
let fixture: Awaited<ReturnType<typeof folderTreeFixture>> | undefined;

test.use({ mode: "tauri" });

// The page fixture attaches to a running app, so the app starts first.
test.beforeAll(async () => {
  fixture = await folderTreeFixture();
  desktop = await startDesktopWithFixture(fixture, 45_000, {
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(fixture.isolation, "folder-suggestions.toml"),
    XDG_DATA_HOME: join(fixture.isolation, "data"),
  });
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
  if (fixture) await rm(fixture.isolation, { recursive: true, force: true });
});

test("folder tree layout, navigation and focus in the desktop shell", async ({ tauriPage }) => {
  test.setTimeout(150_000);
  const page = await tauriPage.waitForWindow(window => window.label === "main", { timeout: 30_000 });
  await driveFolderTree(fixture!, {
    evaluate: (source: string) => page.evaluate(source),
    press: (key: string) => page.keyboard.press(key),
    step: (name: string, check: () => Promise<unknown>) => test.step(name, check),
  });
});
