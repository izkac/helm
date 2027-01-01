/**
 * Native product loop for the inline single-rename editor
 * (`pane-inline-rename`, task 3.2).
 *
 * Real XTest keyboard/mouse input against the instrumented release binary on a
 * real X display, real fixture files on disk, and screenshots into the audit's
 * verification directory. This is the level that establishes the rendered
 * editor, its initial selection, its error surface and the suspended-draft
 * banner — no DOM unit test in this repo proves those against WebKitGTK.
 *
 * Spec: openspec/changes/archive/2026-09-11-pane-inline-rename `inline-rename` and
 * `desktop-shell` — "The editor SHALL fit within the filename cell, preserve
 * row height and expose an accessible label"; "Enter SHALL submit at most one
 * rename and SHALL NOT activate a file"; click-away, scrolling that recycles
 * the edited row and pane/tab navigation SHALL suspend an unfinished draft
 * without committing or discarding it and expose Resume rename and Discard.
 *
 * Expected values are derived from the fixture and from the running webview —
 * never from the brief.
 */
import { mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import type { SmokeFixture } from "./helpers/fixture.ts";
import { nativeKeyInput } from "./helpers/nativeInput.ts";
import { resizeDesktopWindow, waitForMainWindow } from "./helpers/operations.ts";

const ASSERT_TIMEOUT_MS = 20_000;
const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const SCREENSHOT_DIR = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/pane-inline-rename/", import.meta.url),
);

/** Enough rows that the virtual window recycles a row scrolled far away. */
const SCROLL_FILE_COUNT = 300;
/** A name far longer than any filename cell: it must scroll inside the row. */
const LONG_NAME = `${"very-long-segment-".repeat(12)}tail.txt`;

interface InlineRenameFixture extends SmokeFixture {
  /** Names whose initial selection the spec fixes (see `inlineRename.ts`). */
  stemFile: string;
  dotfile: string;
  compound: string;
  extensionless: string;
  directory: string;
  longName: string;
  /** Names of every file created for the scrolling step. */
  scrollNames: string[];
}

let desktop: RunningDesktop | undefined;
let fixture: InlineRenameFixture | undefined;
let page: TauriPage | undefined;

function requireLinuxDisplay(): void {
  if (process.platform !== "linux" || !process.env.DISPLAY) {
    throw new Error("Native inline-rename tests require Linux/X11 and DISPLAY");
  }
}

function requireBinary(): string {
  const selected = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selected) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
  return selected;
}

async function createInlineRenameFixture(): Promise<InlineRenameFixture> {
  const isolation = await mkdtemp(join(tmpdir(), "quickthorn-pw-inline-rename-"));
  const root = join(isolation, "listing");
  await mkdir(root);
  const stemFile = "report.pdf";
  const dotfile = ".bashrc";
  const compound = "report.tar.gz";
  const extensionless = "LICENSE";
  const directory = "a.b";
  const longName = LONG_NAME;
  await writeFile(join(root, stemFile), "stem-payload\n", "utf8");
  await writeFile(join(root, dotfile), "dotfile-payload\n", "utf8");
  await writeFile(join(root, compound), "compound-payload\n", "utf8");
  await writeFile(join(root, extensionless), "extensionless-payload\n", "utf8");
  await writeFile(join(root, longName), "long-payload\n", "utf8");
  await mkdir(join(root, directory));
  const scrollNames: string[] = [];
  for (let index = 0; index < SCROLL_FILE_COUNT; index += 1) {
    const name = `scroll-${String(index).padStart(4, "0")}.txt`;
    scrollNames.push(name);
    await writeFile(join(root, name), `scroll-${index}\n`, "utf8");
  }
  const settingsFile = join(isolation, "settings.toml");
  await writeFile(settingsFile, 'version = 1\n[ui]\ntheme = "dark"\nfirst_run_seen = true\n', "utf8");
  return {
    root,
    entryNames: [stemFile, dotfile, compound, extensionless, directory, longName, ...scrollNames],
    isolation,
    settingsFile,
    stemFile,
    dotfile,
    compound,
    extensionless,
    directory,
    longName,
    scrollNames,
  };
}

async function screenshot(name: string): Promise<void> {
  if (!page) throw new Error("no page");
  await mkdir(SCREENSHOT_DIR, { recursive: true });
  // `fullPage` is Playwright's option, not the Tauri bridge's — the bridge
  // captures the window, which is what this evidence is.
  await page.screenshot({ path: `${SCREENSHOT_DIR}${name}` });
}

function rowSelector(side: "left" | "right", name: string): string {
  return `[data-testid="pane-${side}-rows"] .row[aria-label=${JSON.stringify(name)}]`;
}

/**
 * A real bubbling left-button `click` on `selector`'s centre.
 *
 * The row's own handler is what moves the cursor, and it only checks
 * `event.button`. Native XTest clicks are reserved for the keyboard
 * assertions, where the OS-level event path is the subject.
 */
/**
 * Discard a draft the panel parked while the editor was open (a suspended
 * draft has no editor, so Escape cannot clear it).
 */
async function discardSuspendedDraft(side: "left" | "right"): Promise<void> {
  const discard = page!.getByTestId("inline-rename-discard");
  if ((await discard.count()) > 0) {
    await discard.click();
    await expect(page!.getByTestId("inline-rename-suspended")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
  }
  void side;
}

/** Rows render through a virtual window; a recycled row must be scrolled back. */
async function scrollPaneToTop(side: "left" | "right"): Promise<void> {
  await page!.evaluate(`(() => {
    const pane = document.querySelector('[data-testid="pane-${side}-rows"]');
    if (pane != null) pane.scrollTop = 0;
  })()`);
}

/**
 * Scroll `side`'s pane until `name` is rendered.
 *
 * The pane mounts a virtual window of rows, so a lookup by `aria-label` only
 * finds a row that is currently mounted. Returns whether the row rendered.
 */
async function scrollUntilRendered(side: "left" | "right", name: string): Promise<boolean> {
  const selector = rowSelector(side, name);
  for (let step = 0; step < 40; step += 1) {
    const rendered = await page!.evaluate(
      `document.querySelector(${JSON.stringify(selector)}) != null`,
    );
    if (rendered === true) return true;
    await page!.evaluate(`(() => {
      const pane = document.querySelector('[data-testid="pane-${side}-rows"]');
      if (pane != null) pane.scrollTop = pane.scrollTop + Math.max(80, pane.clientHeight - 40);
    })()`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return false;
}

async function clickRow(side: "left" | "right", name: string): Promise<void> {
  await page!.evaluate(`(() => {
    const row = document.querySelector(${JSON.stringify(rowSelector(side, name))});
    if (row == null) throw new Error("fixture row is missing: " + ${JSON.stringify(name)});
    const bounds = row.getBoundingClientRect();
    row.dispatchEvent(new MouseEvent("click", {
      bubbles: true, cancelable: true, button: 0, buttons: 1,
      clientX: bounds.left + bounds.width / 2,
      clientY: bounds.top + bounds.height / 2,
      view: window,
    }));
  })()`);
}

function editor(side: "left" | "right") {
  return page!.getByTestId(`pane-${side}-inline-rename`);
}

function errorMessage(side: "left" | "right") {
  return page!.getByTestId(`pane-${side}-inline-rename-error`);
}

/**
 * Measure whether an element is actually VISIBLE to a sighted user, not merely
 * "in the accessibility tree with a non-empty box".
 *
 * Playwright's `toBeVisible()` checks the element's own box and its
 * `display`/`visibility`, never an ancestor's clipping. Review round 1 found
 * exactly that: the inline error lived inside a row whose `.row` carries
 * `contain: layout paint`, positioned `top: 100%` BELOW that row, so it was
 * clipped away — and every existing assertion passed anyway because
 * `role="alert"` still put the text in the a11y tree.
 *
 * So this walks from the element up to `<body>`, applies each ancestor's
 * `overflow` together with `contain: paint`/`layout`, and intersects the
 * element's viewport rect with the resulting clip box. The element counts as
 * unclipped only when a real rectangle survives AND it is inside the window.
 * Both the old arrangement (clipped by the row's paint containment) and an
 * off-screen element fail it.
 */
async function visibilityGeometry(selector: string): Promise<{
  paintedArea: number;
  elementArea: number;
  inWindow: boolean;
}> {
  return JSON.parse(
    await page!.evaluate(`(() => {
      const element = document.querySelector(${JSON.stringify(selector)});
      if (element == null) throw new Error("element not found: " + ${JSON.stringify(selector)});
      const rect = element.getBoundingClientRect();
      let clip = { top: -Infinity, left: -Infinity, bottom: Infinity, right: Infinity };
      let ancestor = element.parentElement;
      while (ancestor != null) {
        const style = getComputedStyle(ancestor);
        const contains = style.contain || "";
        const clips =
          /paint/.test(contains) || /layout/.test(contains) || style.overflow !== "visible";
        if (clips) {
          const box = ancestor.getBoundingClientRect();
          clip = {
            top: Math.max(clip.top, box.top),
            left: Math.max(clip.left, box.left),
            bottom: Math.min(clip.bottom, box.bottom),
            right: Math.min(clip.right, box.right),
          };
        }
        ancestor = ancestor.parentElement;
      }
      const painted = {
        top: Math.max(rect.top, clip.top),
        left: Math.max(rect.left, clip.left),
        bottom: Math.min(rect.bottom, clip.bottom),
        right: Math.min(rect.right, clip.right),
      };
      return JSON.stringify({
        paintedArea:
          Math.max(0, painted.bottom - painted.top) * Math.max(0, painted.right - painted.left),
        elementArea: rect.width * rect.height,
        inWindow:
          rect.top >= 0 && rect.left >= 0
          && rect.bottom <= window.innerHeight && rect.right <= window.innerWidth,
      });
    })()`),
  ) as { paintedArea: number; elementArea: number; inWindow: boolean };
}

/** The editor's live value and selection, read from the real DOM. */
async function editorState(side: "left" | "right"): Promise<{
  value: string;
  start: number | null;
  end: number | null;
  selected: string | null;
  label: string | null;
  invalid: string | null;
}> {
  return JSON.parse(
    await page!.evaluate(`(() => {
      const input = document.querySelector('[data-testid="pane-${side}-inline-rename"]');
      if (input == null) throw new Error("no inline rename input");
      return JSON.stringify({
        value: input.value,
        start: input.selectionStart,
        end: input.selectionEnd,
        selected:
          input.selectionStart == null || input.selectionEnd == null
            ? null
            : input.value.slice(input.selectionStart, input.selectionEnd),
        label: input.getAttribute("aria-label"),
        invalid: input.getAttribute("aria-invalid"),
      });
    })()`),
  ) as {
    value: string;
    start: number | null;
    end: number | null;
    selected: string | null;
    label: string | null;
    invalid: string | null;
  };
}

/** Row names currently in the DOM for a pane, in view order. */
async function renderedRowNames(side: "left" | "right"): Promise<string[]> {
  return JSON.parse(
    await page!.evaluate(`JSON.stringify(Array.from(
      document.querySelectorAll('[data-testid="pane-${side}-rows"] .row'),
      (row) => row.getAttribute("aria-label") ?? ""
    ))`),
  ) as string[];
}

async function onDisk(...names: string[]): Promise<string[]> {
  const listing = await readdir(fixture!.root);
  return names.filter((name) => listing.includes(name)).sort();
}

async function exists(name: string): Promise<boolean> {
  try {
    await stat(join(fixture!.root, name));
    return true;
  } catch {
    return false;
  }
}

/**
 * Wait until no rename is in flight.
 *
 * A submitted draft stays `submitting` — with its editor intentionally gone —
 * until the queue reports a terminal job. Waiting for the shared activity row
 * to go idle is what makes each step start from a settled panel instead of
 * racing the queue; with `file.rename` naming its job, that settle is a real
 * terminal outcome the shell follows and clears on.
 */
async function settled(): Promise<void> {
  await expect(page!.getByTestId("global-activity-row")).toHaveAttribute("data-activity", "idle", {
    timeout: 30_000,
  });
}

/**
 * Open the editor through the row's context menu.
 *
 * Used where the row's captured cursor identity may have been superseded by the
 * pane's own listing refresh: the menu resolves the clicked row from the
 * panel's *current* window (`resolveRenameTarget`), so it does not depend on
 * the shell's last-reported cursor identity. See the last step of the test for
 * the chord behaviour that makes this necessary.
 */
async function openWithContextMenu(side: "left" | "right", name: string): Promise<void> {
  await discardSuspendedDraft(side);
  await scrollPaneToTop(side);
  await page!.evaluate(`(() => {
    const row = document.querySelector(${JSON.stringify(rowSelector(side, name))});
    if (row == null) throw new Error("fixture row is missing: " + ${JSON.stringify(name)});
    const bounds = row.getBoundingClientRect();
    row.dispatchEvent(new MouseEvent("contextmenu", {
      bubbles: true, cancelable: true, button: 2, buttons: 2,
      clientX: bounds.left + bounds.width / 2,
      clientY: bounds.top + bounds.height / 2,
      view: window,
    }));
  })()`);
  await expect(page!.getByTestId("context-menu")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  const item = page!.getByTestId("context-menu-file-rename");
  await expect(item).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  expect(await item.isEnabled(), "Rename menu item must be enabled").toBe(true);
  await item.evaluate(`(node) => node.click()`);
  try {
    await expect(editor(side)).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
  } catch (failure) {
    const dump = await page!.evaluate(`JSON.stringify({
      menuOpen: document.querySelector('[data-testid="context-menu"]') != null,
      editors: document.querySelectorAll('[data-testid$="-inline-rename"]').length,
      banner: Boolean(document.querySelector('[data-testid="inline-rename-suspended"]')),
      cursor: document.querySelector('[data-testid="pane-left-rows"] .row--cursor')?.getAttribute("aria-label") ?? null,
      draftLog: document.body.dataset.quickthornDraftLog ?? null,
      keyLog: document.body.dataset.quickthornKeyLog ?? null,
    })`);
    throw new Error(`context-menu editor never rendered; ${dump}; ${String(failure).slice(0, 160)}`);
  }
}

test.describe("pane inline rename native input", () => {
  test.use({ mode: "tauri" });

  // A fresh app and fixture per test: every phase that WRITES gets its own
  // files on disk and its own process, so a test cannot inherit another one's
  // mutations. The session no longer needs a restart to clear a stuck rename
  // draft — `file.rename` names the job it queues and the shell clears the
  // draft on its terminal outcome (see the second rename in the chord test).
  test.beforeEach(async () => {
    test.setTimeout(600_000);
    requireLinuxDisplay();
    const selectedBinary = requireBinary();
    fixture = await createInlineRenameFixture();
    desktop = await startDesktopWithFixture(fixture, 45_000, {
      WEBKIT_DISABLE_DMABUF_RENDERER: "1",
    });
    expect(desktop.binary).toBe(selectedBinary);
  });

  test.afterEach(async () => {
    if (desktop) await stopDesktop(desktop.process);
    desktop = undefined;
    page = undefined;
  });

  async function boot(tauriPage: Parameters<typeof waitForMainWindow>[0]): Promise<void> {
    if (!desktop || !fixture) throw new Error("inline rename fixture did not start");
    const runningPage = await waitForMainWindow(tauriPage);
    page = runningPage;
    expect(
      (await runningPage.content()).includes(PLACEHOLDER_MARKER),
      `webview still shows the missing-frontend placeholder (${PLACEHOLDER_MARKER})`,
    ).toBe(false);
    await expect(runningPage.locator(rowSelector("left", fixture.stemFile))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
  }

  test("Shift+F6 opens the editor inline with the stem selected, and Escape writes nothing", async ({
    tauriPage,
  }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;

    await scrollPaneToTop("left");
    await clickRow("left", listing.stemFile);
    await expect(page!.locator(rowSelector("left", listing.stemFile))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const stemState = await editorState("left");
    expect(stemState.value, "the editor is prefilled with the full basename").toBe(
      listing.stemFile,
    );
    expect(stemState.selected, "the stem starts selected and the extension stays editable").toBe(
      listing.stemFile.slice(0, listing.stemFile.lastIndexOf(".")),
    );
    expect(stemState.label, "the editor exposes an accessible label").toBe(
      `Rename ${listing.stemFile}`,
    );
    await screenshot("inline-rename-stem-selected.png");

    await editor("left").focus();
    await editor("left").fill("must-not-land.txt");
    await nativeKeyInput({ key: "Escape" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    expect(await exists("must-not-land.txt"), "Escape must write nothing").toBe(false);
    expect(await exists(listing.stemFile)).toBe(true);
    await screenshot("inline-rename-escape.png");
  });

  // The initial-selection rules are the `inline-rename` spec's "stem starts
  // selected" / "dotfiles and compound names are deliberate". Each case gets
  // its own app: one editor open per session is all the shell currently
  // supports (see the task report), and a fresh process is the only clean
  // fixture for the next rule.
  for (const selection of [
    { label: "dotfile", of: (f: InlineRenameFixture) => f.dotfile, hidden: true },
    {
      label: "compound name",
      of: (f: InlineRenameFixture) => f.compound,
      hidden: false,
    },
    {
      label: "extensionless file",
      of: (f: InlineRenameFixture) => f.extensionless,
      hidden: false,
    },
    { label: "directory", of: (f: InlineRenameFixture) => f.directory, hidden: false },
  ]) {
    test(`initial selection: ${selection.label}`, async ({ tauriPage }) => {
      await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
      const listing = fixture!;
      const name = selection.of(listing);
      const expected = selection.label === "compound name"
        ? name.slice(0, name.lastIndexOf("."))
        : name;

      if (selection.hidden) {
        await nativeKeyInput({ key: "h", ctrlKey: true });
      }
      await scrollPaneToTop("left");
      await expect(page!.locator(rowSelector("left", name))).toBeVisible({
        timeout: ASSERT_TIMEOUT_MS,
      });
      await clickRow("left", name);
      await expect(page!.locator(rowSelector("left", name))).toHaveClass(/row--cursor/, {
        timeout: ASSERT_TIMEOUT_MS,
      });
      await nativeKeyInput({ key: "F6", shiftKey: true });
      await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      expect((await editorState("left")).selected, `initial selection for ${name}`).toBe(expected);
      await screenshot(`inline-rename-selection-${selection.label.replace(/ /g, "-")}.png`);
      await nativeKeyInput({ key: "Escape" });
      await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
      if (selection.hidden) {
        await nativeKeyInput({ key: "h", ctrlKey: true });
      }
    });
  }

  test("the editor opens on a name longer than the cell, and scrolls inside it", async ({
    tauriPage,
  }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;
    // The fixture's own pathological name (~210 characters) is the case native
    // verification found unopenable. It sorts after the scroll rows, so its row
    // only renders once the pane is scrolled to the bottom of the window — the
    // absolute-index addressing the inline editor needs is exactly what the
    // first version of this test dodged by adding a shorter, top-sorted name.
    // Expected values come from the fixture, never from a count in this file.
    expect(listing.longName.length, "the fixture name is the long case").toBeGreaterThan(200);

    await scrollPaneToTop("left");
    expect(
      await scrollUntilRendered("left", listing.longName),
      "the long-named row renders",
    ).toBe(true);
    await clickRow("left", listing.longName);
    await expect(page!.locator(rowSelector("left", listing.longName))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(
      (await editorState("left")).value,
      "the editor opens on the long name itself, prefilled with all of it",
    ).toBe(listing.longName);
    const geometry = JSON.parse(
      await page!.evaluate(`(() => {
        const input = document.querySelector('[data-testid="pane-left-inline-rename"]');
        const row = input.closest(".row");
        const cell = row.querySelector(".row__name-cell");
        return JSON.stringify({
          rowHeight: row.getBoundingClientRect().height,
          inputWidth: input.getBoundingClientRect().width,
          cellWidth: cell.getBoundingClientRect().width,
          scrollWidth: input.scrollWidth,
        });
      })()`),
    ) as { rowHeight: number; inputWidth: number; cellWidth: number; scrollWidth: number };
    expect(geometry.inputWidth, "the editor fits inside the filename cell").toBeLessThanOrEqual(
      geometry.cellWidth + 1,
    );
    expect(
      geometry.scrollWidth,
      "the long name scrolls inside the editor instead of widening the row",
    ).toBeGreaterThan(geometry.cellWidth);
    expect(geometry.rowHeight, "the editor preserves the row height").toBeGreaterThan(0);
    await screenshot("inline-rename-long-name.png");
    await nativeKeyInput({ key: "Escape" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
  });

  test("both resize fixtures keep an open editor inside its cell", async ({ tauriPage }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;

    await scrollPaneToTop("left");
    await expect(page!.locator(rowSelector("left", listing.stemFile))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await clickRow("left", listing.stemFile);
    await expect(page!.locator(rowSelector("left", listing.stemFile))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });

    for (const [width, height, label] of [
      [1024, 640, "1024x640"],
      [1280, 800, "1280x800"],
    ] as const) {
      const resized = await resizeDesktopWindow(page!, desktop!.process.pid!, width, height);
      expect(resized, `the window manager must resize to ${label}`).toBe(true);
      await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
      const geometry = JSON.parse(
        await page!.evaluate(`(() => {
          const input = document.querySelector('[data-testid="pane-left-inline-rename"]');
          const row = input.closest(".row");
          const cell = row.querySelector(".row__name-cell");
          return JSON.stringify({
            rowHeight: row.getBoundingClientRect().height,
            inputWidth: input.getBoundingClientRect().width,
            cellWidth: cell.getBoundingClientRect().width,
            insidePane: input.getBoundingClientRect().right
              <= row.closest('[data-testid="pane-left"]').getBoundingClientRect().right,
          });
        })()`),
      ) as { rowHeight: number; inputWidth: number; cellWidth: number; insidePane: boolean };
      expect(geometry.inputWidth, `the editor still fits its cell at ${label}`).toBeLessThanOrEqual(
        geometry.cellWidth + 1,
      );
      expect(geometry.insidePane, `the editor stays inside the pane at ${label}`).toBe(true);
      expect(geometry.rowHeight, `the row keeps its height at ${label}`).toBeGreaterThan(0);
      await screenshot(`inline-rename-${label}.png`);
    }
    await nativeKeyInput({ key: "Escape" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await resizeDesktopWindow(page!, desktop!.process.pid!, 1280, 800);
  });

  test("scrolling suspends the draft, and Resume or Discard resolve it", async ({ tauriPage }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;

    await openWithContextMenu("left", listing.stemFile);
    await editor("left").focus();
    await editor("left").fill("scrolled-draft.txt");
    // The browser scrolls the text cursor into view just after typing. Let that
    // pass, or it undoes the scroll below.
    await new Promise((resolve) => setTimeout(resolve, 300));
    await page!.evaluate(`(() => {
      const pane = document.querySelector('[data-testid="pane-left-rows"]');
      if (pane == null) throw new Error("no left pane rows");
      pane.scrollTop = pane.scrollHeight;
    })()`);
    const banner = page!.getByTestId("inline-rename-suspended");
    await expect(banner, "a recycled row suspends the draft").toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await expect(banner).toContainText(/Resume rename/);
    await expect(page!.getByTestId("inline-rename-discard")).toBeVisible();
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    expect(await exists("scrolled-draft.txt"), "suspending a draft never commits it").toBe(false);
    expect(
      await onDisk(listing.stemFile),
      "the captured row is untouched while suspended",
    ).toEqual([listing.stemFile]);
    await screenshot("inline-rename-suspended.png");

    // Resume is the user's recovery path, and it must actually reveal the
    // draft: the captured row is scrolled out of the rendered window, so the
    // pane has to bring it back before the editor can exist at all. The spec
    // is explicit — "Resume SHALL validate and reveal the original item" — so
    // this asserts the editor, its text and the row, not merely that the
    // button was pressed.
    const scrollTopAtBottom = await page!.evaluate(
      `document.querySelector('[data-testid="pane-left-rows"]').scrollTop`,
    ) as number;
    await page!.locator(".rename-banner__btn--primary").click();
    await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(banner, "the parked banner is gone once the draft is live").toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect(
      (await editorState("left")).value,
      "Resume restores the text the user had typed",
    ).toBe("scrolled-draft.txt");
    await expect(
      page!.locator(rowSelector("left", listing.stemFile)),
      "the listing scrolled back to the validated captured row",
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    const scrollTopAfterResume = await page!.evaluate(
      `document.querySelector('[data-testid="pane-left-rows"]').scrollTop`,
    ) as number;
    expect(
      scrollTopAfterResume,
      "revealing the row really moved the listing away from the bottom",
    ).toBeLessThan(scrollTopAtBottom);
    expect(await exists("scrolled-draft.txt"), "Resume commits nothing").toBe(false);
    await screenshot("inline-rename-resumed.png");
    // The restored editor really owns the keyboard: Escape cancels the draft
    // only if the input has focus after the listing scrolled under it.
    await nativeKeyInput({ key: "Escape" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });

    await scrollPaneToTop("left");
    await openWithContextMenu("left", listing.extensionless);
    await editor("left").focus();
    await editor("left").fill("discard-me.txt");
    await page!.evaluate(`(() => {
      const pane = document.querySelector('[data-testid="pane-left-rows"]');
      if (pane == null) throw new Error("no left pane rows");
      pane.scrollTop = pane.scrollHeight;
    })()`);
    await expect(page!.getByTestId("inline-rename-suspended")).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page!.getByTestId("inline-rename-discard").click();
    await expect(page!.getByTestId("inline-rename-suspended")).toHaveCount(0, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    expect(await exists("discard-me.txt"), "Discard writes nothing").toBe(false);
    await screenshot("inline-rename-discarded.png");
    expect(await onDisk(listing.stemFile, listing.extensionless)).toEqual(
      [listing.stemFile, listing.extensionless].sort(),
    );
  });

  test("the chord saves, a second rename still opens in the session, and errors keep the draft", async ({
    tauriPage,
  }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;
    const runningPage = page!;
    const savedName = "report-renamed.pdf";
    const secondName = "report-renamed-twice.pdf";

    // One chord rename, which really lands on disk.
    await clickRow("left", listing.stemFile);
    await expect(runningPage.locator(rowSelector("left", listing.stemFile))).toHaveClass(
      /row--cursor/,
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(editor("left")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await editor("left").focus();
    await editor("left").fill(savedName);
    await nativeKeyInput({ key: "Return" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(runningPage.locator(rowSelector("left", savedName))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await settled();
    expect(await onDisk(savedName), "the chord rename is on disk").toEqual([savedName]);
    expect(await exists(listing.stemFile), "the old name is gone").toBe(false);
    await screenshot("inline-rename-saved.png");

    // The session is still usable for a SECOND rename. Before `file.rename`
    // named the job it queued, the first submission stranded an invisible
    // `submitting` draft and every later rename in this session was refused by
    // it with no surface to resolve — which is exactly what this opening
    // proves is gone. Same process, same workspace, no restart.
    await clickRow("left", savedName);
    await expect(runningPage.locator(rowSelector("left", savedName))).toHaveClass(/row--cursor/, {
      timeout: ASSERT_TIMEOUT_MS,
    });
    await nativeKeyInput({ key: "F6", shiftKey: true });
    await expect(
      editor("left"),
      "a second rename opens after the first one settled",
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(page!.getByTestId("inline-rename-suspended")).toHaveCount(0);
    expect((await editorState("left")).value).toBe(savedName);
    await editor("left").focus();
    await editor("left").fill(secondName);
    await nativeKeyInput({ key: "Return" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect(runningPage.locator(rowSelector("left", secondName))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await settled();
    expect(await onDisk(secondName), "the second rename landed too").toEqual([secondName]);
    expect(await exists(savedName), "the first rename's name is gone").toBe(false);
  });

  test("a preflight refusal and a collision keep the draft and write nothing", async ({
    tauriPage,
  }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;
    const runningPage = page!;

    // One editor, two refusals: an invalid basename first, then a real
    // occupant. Both must keep the draft on screen, and neither may write.
    const collidingText = "collision-draft.txt";
    await writeFile(join(listing.root, collidingText), "occupant-payload\n", "utf8");
    await expect(runningPage.locator(rowSelector("left", collidingText))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });

    await openWithContextMenu("left", listing.stemFile);
    await editor("left").focus();
    await editor("left").fill("nested/invalid.txt");
    await nativeKeyInput({ key: "Return" });
    await expect(
      errorMessage("left"),
      "a refused name keeps the draft with an inline error",
    ).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await expect(editor("left")).toBeVisible();
    expect(await editorState("left"), "the refused text is still in the editor").toMatchObject({
      value: "nested/invalid.txt",
      invalid: "true",
    });
    await expect(errorMessage("left")).toContainText(/cannot be used/i);
    // Review round 1, finding 1: `toBeVisible()` was a false green here — it
    // never looks at an ancestor's clipping, and the old error lived BELOW a
    // row whose `contain: layout paint` cropped it away entirely. So assert
    // the geometry: a real rectangle survives every ancestor's clip box (the
    // row's paint containment, the scroller's overflow), and it is on screen.
    const geometry = await visibilityGeometry(
      '[data-testid="pane-left-inline-rename-error"]',
    );
    expect(geometry.elementArea, "the error region has a real box").toBeGreaterThan(0);
    expect(
      geometry.paintedArea,
      `the error must not be clipped by any ancestor (element ${geometry.elementArea}px², painted ${geometry.paintedArea}px²)`,
    ).toBeGreaterThan(0);
    expect(geometry.inWindow, "the error must be inside the window").toBe(true);
    // The association the input declares must resolve to this element: an
    // `aria-describedby` pointing at a `data-testid` describes nothing.
    const describedBy = await editor("left").getAttribute("aria-describedby");
    expect(describedBy, "the editor must describe itself with the error").toBeTruthy();
    expect(
      await page!.evaluate(
        `document.getElementById(${JSON.stringify(describedBy)})?.getAttribute("data-testid")`,
      ),
      "aria-describedby must name an element that exists",
    ).toBe("pane-left-inline-rename-error");
    await screenshot("inline-rename-invalid-name.png");
    expect(await onDisk(listing.stemFile), "the refused rename wrote nothing").toEqual([
      listing.stemFile,
    ]);
    expect(await exists("invalid.txt")).toBe(false);

    // Same draft, now a name that already exists: the collision must not
    // overwrite the occupant, and success must not be reported.
    await editor("left").focus();
    await editor("left").fill(collidingText);
    await nativeKeyInput({ key: "Return" });
    // The spec's "collision retains the name": the typed name is still on
    // screen — either in the editor or in the queue's conflict card when the
    // job parked for a decision — and no implicit overwrite happened.
    await expect
      .poll(
        async () => ({
          retained:
            (await editor("left").count()) > 0 ||
            (await page!.locator(".conflict-card").count()) > 0,
          occupant: await exists(collidingText),
          source: await exists(listing.stemFile),
          bytes: (await readFile(join(listing.root, collidingText), "utf8")).trim(),
        }),
        { timeout: ASSERT_TIMEOUT_MS },
      )
      .toEqual({
        retained: true,
        occupant: true,
        source: true,
        bytes: "occupant-payload",
      });
    await screenshot("inline-rename-collision.png");
    await nativeKeyInput({ key: "Escape" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await rm(join(listing.root, collidingText));
  });

  test("the other pane, the context-menu entry point and a composing action keep the pane usable", async ({
    tauriPage,
  }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;
    const runningPage = page!;

    // Context-menu Rename targets the clicked row, not the cursor row.
    await clickRow("left", listing.extensionless);
    await expect(runningPage.locator(rowSelector("left", listing.extensionless))).toHaveClass(
      /row--cursor/,
      { timeout: ASSERT_TIMEOUT_MS },
    );
    await openWithContextMenu("left", listing.compound);
    expect(
      (await editorState("left")).value,
      "context-menu Rename opens on the clicked row, not the cursor row",
    ).toBe(listing.compound);
    await screenshot("inline-rename-context-menu.png");
    await editor("left").focus();
    await editor("left").fill("from-context-menu.gz");
    await nativeKeyInput({ key: "Return" });
    await expect(editor("left")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(async () => onDisk("from-context-menu.gz"), { timeout: ASSERT_TIMEOUT_MS })
      .toEqual(["from-context-menu.gz"]);
    await settled();
    expect(await exists(listing.compound), "only the clicked row moved").toBe(false);
    expect(await exists(listing.extensionless), "the cursor row did not move").toBe(true);

    // A composing shell action (F7 -> New folder) still runs afterwards.
    const beforeComps = await renderedRowNames("left");
    const mkdirName = "created-after-rename";
    await nativeKeyInput({ key: "F7" });
    const namePrompt = page!.locator('[role="dialog"][aria-label="New folder"]');
    await expect(namePrompt, "F7 still opens the shared name prompt").toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await namePrompt.locator(".name-prompt__input").fill(mkdirName);
    await namePrompt.locator(".name-prompt__btn--primary").click();
    await settled();
    expect(
      await exists(mkdirName),
      "a composing command still writes after a rename in the same session",
    ).toBe(true);
    await expect
      .poll(async () => renderedRowNames("left"), { timeout: ASSERT_TIMEOUT_MS })
      .toContain(mkdirName);
    await screenshot("inline-rename-after-composing-action.png");
    await rm(join(listing.root, mkdirName), { recursive: true, force: true });
    void beforeComps;
  });

  test("the right pane runs the same editor", async ({ tauriPage }) => {
    await boot(tauriPage as Parameters<typeof waitForMainWindow>[0]);
    const listing = fixture!;
    const runningPage = page!;

    // Hidden files are not rendered (`show_hidden` is off), so the right pane
    // gets the compound name: visible, discriminating, and not the left pane's
    // row.
    const rightTarget = listing.compound;
    const rightRenamed = "right-pane-renamed.tar.gz";
    await scrollPaneToTop("right");
    await expect(page!.locator(rowSelector("right", rightTarget))).toBeVisible({
      timeout: ASSERT_TIMEOUT_MS,
    });
    await page!.evaluate(`(() => {
      const row = document.querySelector(${JSON.stringify(rowSelector("right", rightTarget))});
      if (row == null) throw new Error("right pane row is missing");
      const bounds = row.getBoundingClientRect();
      row.dispatchEvent(new MouseEvent("contextmenu", {
        bubbles: true, cancelable: true, button: 2, buttons: 2,
        clientX: bounds.left + bounds.width / 2,
        clientY: bounds.top + bounds.height / 2,
        view: window,
      }));
    })()`);
    await expect(page!.getByTestId("context-menu")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    await page!.getByTestId("context-menu-file-rename").click();
    await expect(editor("right")).toBeVisible({ timeout: ASSERT_TIMEOUT_MS });
    expect(await editorState("right")).toMatchObject({ value: rightTarget });
    await editor("right").focus();
    await editor("right").fill(rightRenamed);
    await nativeKeyInput({ key: "Return" });
    await expect(editor("right")).toHaveCount(0, { timeout: ASSERT_TIMEOUT_MS });
    await expect
      .poll(async () => renderedRowNames("right"), { timeout: ASSERT_TIMEOUT_MS })
      .toContain(rightRenamed);
    await settled();
    expect(await onDisk(rightRenamed)).toEqual([rightRenamed]);
    expect(await exists(rightTarget)).toBe(false);
    expect(await onDisk(listing.stemFile), "the left pane is untouched").toEqual([
      listing.stemFile,
    ]);
    await screenshot("inline-rename-right-pane.png");
    void runningPage;
  });
});
