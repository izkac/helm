/**
 * `pane-mouse-actions` 3.3: native internal Copy / Shift-Move / Ctrl+Shift
 * drops and external OS drops onto a child directory row, an ordinary file row
 * and pane background; destination disk paths, modifier feedback, and the
 * feedback clearing on every terminal path.
 *
 * Real XTest input only (`helpers/nativePointer.py`). External drops come from
 * a foreign X client, the e2e-only GTK drag source
 * (`apps/quickthorn-desktop/examples/e2e_drag_source.rs`), never from synthetic DOM
 * events or a direct ImportFiles call. DOM reads only observe.
 */
import { execFile } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { access, mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect, test } from "./fixtures.ts";
import { startDesktopWithFixture, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { exactRowId, navigatePaneToChild } from "./helpers/drag.ts";
import { startExternalDragSource, type ExternalDragSource } from "./helpers/externalDragSource.ts";
import { createDragDropFixture, type DragDropFixture } from "./helpers/fixture.ts";
import { nativeDragInput, nativeExternalDragInput } from "./helpers/nativeInput.ts";
import { waitForMainWindow } from "./helpers/operations.ts";
import { rowNames } from "./helpers/rowNames.ts";

type Side = "left" | "right";
type Point = [number, number];
interface Modifiers { shiftKey?: boolean; ctrlKey?: boolean }
interface PayloadFile { name: string; path: string; contents: Buffer }
interface PaneFeedback { dragTarget: boolean; badge: string | null; label: string | null; highlighted: string[] }
type Feedback = Record<Side, PaneFeedback>;

const evidence = fileURLToPath(
  new URL("../../../../docs/reports/pane-audit-2026-09-09/verification/pane-mouse-actions/", import.meta.url),
);

let desktop: RunningDesktop | undefined;
let fixture: DragDropFixture;
let token: string;
let childName: string;
let childDir: string;
let ordinaryName: string;
let externalDir: string;
const payload = new Map<string, PayloadFile>();
const outcomes: unknown[] = [];
const results: unknown[] = [];

const idle: PaneFeedback = { dragTarget: false, badge: null, label: null, highlighted: [] };
const cleared: Feedback = { left: idle, right: idle };
/** What the right pane shows while a drop there would submit `effect` into `folder`. */
function hovering(effect: "Copy" | "Move", folder: string, highlighted: string[]): Feedback {
  return { left: idle, right: { dragTarget: true, badge: effect, label: `${effect} into ${folder}`, highlighted } };
}

async function writePayload(dir: string, role: string, name: string): Promise<PayloadFile> {
  const file = {
    name,
    path: join(dir, name),
    contents: Buffer.concat([Buffer.from(`${role}:${token}:`, "utf8"), randomBytes(17 + payload.size)]),
  };
  await writeFile(file.path, file.contents);
  payload.set(role, file);
  return file;
}

function file(role: string): PayloadFile {
  const found = payload.get(role);
  if (found == null) throw new Error(`payload role missing: ${role}`);
  return found;
}

const sha = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");
async function shaAt(path: string): Promise<string | null> {
  try {
    return sha(await readFile(path));
  } catch {
    return null;
  }
}
async function exists(path: string): Promise<boolean> {
  return access(path).then(() => true, () => false);
}
const entries = async (dir: string) => (await readdir(dir)).sort();

test.beforeAll(async () => {
  if (!process.env.QUICKTHORN_DESKTOP_BIN || !process.env.DISPLAY) {
    throw new Error("Select the exact e2e binary and an isolated DISPLAY");
  }
  fixture = await createDragDropFixture();
  token = fixture.destinationName.slice("destination-".length);
  // Right pane: a real child directory and an ordinary file to drop onto.
  childName = `child-${token}`;
  childDir = join(fixture.destinationDir, childName);
  await mkdir(childDir);
  ordinaryName = `ordinary-${token}.txt`;
  await writeFile(join(fixture.destinationDir, ordinaryName), `ordinary:${token}\n`, "utf8");
  // Internal drag sources beside the fixture's own role files.
  for (const { name, contents } of fixture.sourceFiles) {
    payload.set(name.slice(0, -`-${token}.bin`.length), { name, path: join(fixture.sourceDir, name), contents });
  }
  for (const role of ["ctrl-shift", "onto-file", "onto-background", "terminal-escape", "terminal-refused", "terminal-success"]) {
    await writePayload(fixture.sourceDir, role, `${role}-${token}.bin`);
  }
  // External sources live outside both panes; names need percent-encoding.
  externalDir = join(fixture.isolation, `external-${token}`);
  await mkdir(externalDir);
  await writePayload(externalDir, "ext-child-a", `ext-child-a-${token}.bin`);
  await writePayload(externalDir, "ext-child-b", `ext child b ${token} a&雪 %.bin`);
  await writePayload(externalDir, "ext-onto-file", `ext-onto-file-${token}.bin`);
  await writePayload(externalDir, "ext-onto-background", `ext-onto-background-${token}.bin`);
  await writePayload(externalDir, "ext-shift", `ext-shift-${token}.bin`);
  await mkdir(evidence, { recursive: true });
  desktop = await startDesktopWithFixture(fixture, 60_000, { WEBKIT_DISABLE_DMABUF_RENDERER: "1" });
});

test.afterEach(async () => {
  const info = test.info();
  results.push({ title: info.title, status: info.status, errors: info.errors.map(({ message }) => message) });
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  await writeFile(
    join(evidence, "drops-disk-outcomes.json"),
    JSON.stringify(
      {
        spec: "e2e/pane-mouse-actions-drops.spec.ts",
        display: process.env.DISPLAY,
        binary: desktop?.binary,
        dragSource: process.env.QUICKTHORN_E2E_DRAG_SOURCE_BIN,
        date: new Date().toISOString(),
        fixture: { sourceDir: fixture?.sourceDir, destinationDir: fixture?.destinationDir, childDir, externalDir },
        results,
        outcomes,
      },
      null,
      2,
    ),
  );
});

async function attach(tauriPage: Parameters<typeof waitForMainWindow>[0]): Promise<TauriPage> {
  test.setTimeout(150_000);
  const page = await waitForMainWindow(tauriPage);
  const location = '[data-testid="pane-right-breadcrumbs"] button[aria-current="location"]';
  if ((await page.getAttribute(location, "data-target")) !== fixture.destinationDir) {
    await navigatePaneToChild(page, "right", fixture.destinationName, fixture.destinationDir);
  }
  await exactRowId(page, "right", childName);
  return page;
}

async function feedback(page: TauriPage): Promise<Feedback> {
  return JSON.parse(
    await page.evaluate<string>(`JSON.stringify(Object.fromEntries(["left", "right"].map((side) => {
      const text = (id) => document.querySelector('[data-testid="' + id + '"]')?.textContent?.trim() ?? null;
      return [side, {
        dragTarget: document.querySelector('[data-testid="pane-' + side + '"]')?.getAttribute("data-drag-target") === "true",
        badge: text("pane-" + side + "-drop-feedback"),
        label: text("pane-" + side + "-drop-target"),
        highlighted: [...document.querySelectorAll('[data-testid="pane-' + side + '-rows"] .row.row--drop-target')]
          .map((row) => row.getAttribute("aria-label")),
      }];
    })))`),
  ) as Feedback;
}

async function expectFeedback(page: TauriPage, expected: Feedback, message: string): Promise<Feedback> {
  await expect.poll(() => feedback(page), { timeout: 20_000, message }).toEqual(expected);
  return expected;
}

/** A point on the exact rendered row, checked to hit that row. */
async function rowPoint(page: TauriPage, side: Side, name: string): Promise<Point> {
  const id = await exactRowId(page, side, name);
  return JSON.parse(
    await page.evaluate<string>(`JSON.stringify((() => {
      const row = document.getElementById(${JSON.stringify(id)});
      const rect = row.getBoundingClientRect();
      const point = [rect.left + Math.min(90, rect.width / 2), rect.top + rect.height / 2];
      if (document.elementFromPoint(point[0], point[1])?.closest(".row") !== row) throw new Error("row point misses its row");
      return point;
    })())`),
  ) as Point;
}

/** A point in the pane's row scroller below every rendered row, checked to hit no row. */
async function backgroundPoint(page: TauriPage, side: Side): Promise<Point> {
  return JSON.parse(
    await page.evaluate<string>(`JSON.stringify((() => {
      const scroller = document.querySelector('[data-testid="pane-${side}-rows"]');
      const rows = [...scroller.querySelectorAll(".row")];
      const box = scroller.getBoundingClientRect();
      const bottom = rows.length === 0 ? box.top : rows[rows.length - 1].getBoundingClientRect().bottom;
      if (box.bottom - bottom < 40) throw new Error("no background below the rows");
      const point = [box.left + Math.min(120, box.width / 2), bottom + Math.min(80, (box.bottom - bottom) / 2)];
      const hit = document.elementFromPoint(point[0], point[1]);
      if (!scroller.contains(hit) || hit.closest(".row") != null) throw new Error("background point misses the scroller background");
      return point;
    })())`),
  ) as Point;
}

async function scale(page: TauriPage): Promise<number> {
  return (await page.evaluate("window.devicePixelRatio")) as number;
}

async function capture(page: TauriPage, label: string): Promise<string> {
  const screenshot = `drops-${label}.png`;
  await page.screenshot({ path: join(evidence, screenshot) });
  return screenshot;
}

/** Press on the left pane's row and hold a native drag over `target`. */
async function beginInternal(page: TauriPage, sourceName: string, target: Point, modifiers: Modifiers = {}) {
  const gesture = { target, scale: await scale(page) };
  await nativeDragInput({ phase: "begin", source: await rowPoint(page, "left", sourceName), ...gesture, ...modifiers });
  return gesture;
}

async function expectLanded(files: PayloadFile[], dir: string): Promise<void> {
  for (const { name, contents } of files) {
    await expect.poll(() => shaAt(join(dir, name)), { timeout: 20_000, message: `${name} lands in ${dir}` }).toBe(sha(contents));
  }
}

async function diskOutcome(files: PayloadFile[], expectedDir: string, strayDir: string) {
  return Promise.all(
    files.map(async ({ name, path, contents }) => ({
      name,
      expected: join(expectedDir, name),
      expectedSha256: sha(contents),
      landedSha256: await shaAt(join(expectedDir, name)),
      stray: join(strayDir, name),
      strayExists: await exists(join(strayDir, name)),
      source: path,
      sourceExists: await exists(path),
    })),
  );
}

function helperSummary(helper: ExternalDragSource) {
  const count = (event: string) => helper.events.filter((line) => line.event === event).length;
  return {
    pid: helper.pid,
    window: helper.window,
    dataGet: count("data-get"),
    dataDelete: count("data-delete"),
    failed: helper.events.filter((line) => line.event === "failed"),
    endActions: helper.events.filter((line) => line.event === "end").map((line) => line.action),
  };
}

/** Launch the foreign drag source away from the right pane (bottom-left of the root window). */
async function startHelper(files: PayloadFile[]): Promise<ExternalDragSource> {
  const { stdout } = await promisify(execFile)("xwininfo", ["-root"]);
  const height = Number(/Height:\s+(\d+)/.exec(stdout)?.[1]);
  if (!Number.isFinite(height)) throw new Error("root window height unavailable");
  return startExternalDragSource(files.map(({ path }) => path), [0, height - 150, 240, 120]);
}

/** Drag every file offered by a fresh foreign source onto `target` and drop it there. */
async function externalDrop(
  page: TauriPage,
  files: PayloadFile[],
  target: () => Promise<Point>,
  hover: Feedback,
  screenshot: string | null,
  modifiers: Modifiers = {},
) {
  const helper = await startHelper(files);
  try {
    const point = await target();
    const pixels = await scale(page);
    await nativeExternalDragInput({
      sourcePid: helper.pid,
      source: [Math.round(helper.window.width / 2), Math.round(helper.window.height / 2)],
      target: point,
      scale: pixels,
      ...modifiers,
    });
    await expectFeedback(page, hover, "external drag hover names the destination and effect");
    const shot = screenshot == null ? null : await capture(page, screenshot);
    await nativeDragInput({ phase: "drop", target: point, scale: pixels, ...modifiers });
    await expect.poll(() => helperSummary(helper).endActions, { timeout: 20_000, message: "the foreign source saw the drag end" }).toHaveLength(1);
    return { helper: helperSummary(helper), screenshot: shot };
  } finally {
    await helper.stop();
  }
}

test.describe("native drops onto child directories, file rows and background", () => {
  test.describe.configure({ mode: "serial" });
  test.use({ mode: "tauri" });

  test("internal Copy onto a child directory row names the child and lands inside it", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const copy = file("copy");
    const paneBefore = await entries(fixture.destinationDir);
    const gesture = await beginInternal(page, copy.name, await rowPoint(page, "right", childName));
    const hover = await expectFeedback(page, hovering("Copy", childName, [childName]), "hovered child is named with Copy");
    const screenshot = await capture(page, "internal-copy-child-hover");
    await nativeDragInput({ phase: "drop", ...gesture });
    await expectLanded([copy], childDir);
    expect(await entries(fixture.destinationDir), "nothing lands in the pane folder").toEqual(paneBefore);
    expect(await readFile(copy.path), "Copy keeps the source").toEqual(copy.contents);
    const after = await expectFeedback(page, cleared, "feedback clears after the drop");
    outcomes.push({ scenario: "internal Copy onto child row", hover, screenshot, after, disk: await diskOutcome([copy], childDir, fixture.destinationDir) });
  });

  test("internal Shift-drag Move onto the child row moves exactly the dragged file into it", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const move = file("move");
    const paneBefore = await entries(fixture.destinationDir);
    const sourceBefore = await entries(fixture.sourceDir);
    const gesture = await beginInternal(page, move.name, await rowPoint(page, "right", childName), { shiftKey: true });
    const hover = await expectFeedback(page, hovering("Move", childName, [childName]), "Shift shows Move before the drop");
    const screenshot = await capture(page, "internal-move-child-hover");
    await nativeDragInput({ phase: "drop", ...gesture, shiftKey: true });
    await expectLanded([move], childDir);
    await expect.poll(() => exists(move.path), { timeout: 20_000, message: "Move removes the source" }).toBe(false);
    expect(await entries(fixture.sourceDir), "only the dragged file left the source").toEqual(sourceBefore.filter((name) => name !== move.name));
    expect(await entries(fixture.destinationDir), "nothing lands in the pane folder").toEqual(paneBefore);
    const after = await expectFeedback(page, cleared, "feedback clears after the Move");
    outcomes.push({ scenario: "internal Shift Move onto child row", hover, screenshot, after, disk: await diskOutcome([move], childDir, fixture.destinationDir) });
  });

  test("internal Ctrl+Shift drag copies: Ctrl wins in feedback and on disk", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const chosen = file("ctrl-shift");
    const paneBefore = await entries(fixture.destinationDir);
    const gesture = await beginInternal(page, chosen.name, await rowPoint(page, "right", childName));
    await expectFeedback(page, hovering("Copy", childName, [childName]), "no modifier shows Copy");
    await nativeDragInput({ phase: "over", ...gesture, shiftKey: true });
    const shiftOnly = await expectFeedback(page, hovering("Move", childName, [childName]), "Shift alone shows Move");
    await nativeDragInput({ phase: "over", ...gesture, shiftKey: true, ctrlKey: true });
    const hover = await expectFeedback(page, hovering("Copy", childName, [childName]), "Ctrl+Shift shows Copy");
    const screenshot = await capture(page, "internal-ctrl-shift-child-hover");
    await nativeDragInput({ phase: "drop", ...gesture, shiftKey: true, ctrlKey: true });
    await expectLanded([chosen], childDir);
    expect(await readFile(chosen.path), "Ctrl+Shift keeps the source").toEqual(chosen.contents);
    expect(await entries(fixture.destinationDir), "nothing lands in the pane folder").toEqual(paneBefore);
    const after = await expectFeedback(page, cleared, "feedback clears after the Ctrl+Shift drop");
    outcomes.push({ scenario: "internal Ctrl+Shift onto child row", shiftOnly, hover, screenshot, after, disk: await diskOutcome([chosen], childDir, fixture.destinationDir) });
  });

  test("internal drops onto an ordinary file row and onto background land in the pane folder", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const cases: Array<[string, () => Promise<Point>]> = [
      ["onto-file", () => rowPoint(page, "right", ordinaryName)],
      ["onto-background", () => backgroundPoint(page, "right")],
    ];
    for (const [role, target] of cases) {
      const payloadFile = file(role);
      const childBefore = await entries(childDir);
      const gesture = await beginInternal(page, payloadFile.name, await target());
      const hover = await expectFeedback(page, hovering("Copy", fixture.destinationName, []), `${role}: the label names the pane folder, no row is highlighted`);
      const screenshot = await capture(page, `internal-copy-${role}-hover`);
      await nativeDragInput({ phase: "drop", ...gesture });
      await expectLanded([payloadFile], fixture.destinationDir);
      expect(await entries(childDir), `${role}: nothing lands in the child`).toEqual(childBefore);
      expect(await readFile(payloadFile.path)).toEqual(payloadFile.contents);
      const after = await expectFeedback(page, cleared, `${role}: feedback clears after the drop`);
      await expect.poll(() => rowNames(page, '[data-testid="pane-right-rows"] .row')).toContain(payloadFile.name);
      outcomes.push({ scenario: `internal Copy ${role}`, hover, screenshot, after, disk: await diskOutcome([payloadFile], fixture.destinationDir, childDir) });
    }
  });

  test("external drop from a foreign GTK source onto the child row copies into it", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const files = [file("ext-child-a"), file("ext-child-b")];
    const paneBefore = await entries(fixture.destinationDir);
    const { helper, screenshot } = await externalDrop(
      page,
      files,
      () => rowPoint(page, "right", childName),
      hovering("Copy", childName, [childName]),
      "external-copy-child-hover",
    );
    await expectLanded(files, childDir);
    expect(await entries(fixture.destinationDir), "nothing lands in the pane folder").toEqual(paneBefore);
    for (const external of files) expect(await readFile(external.path), "the external source remains").toEqual(external.contents);
    expect(helper, "the source served the URIs once, the destination chose Copy and never asked for a delete").toEqual({
      ...helper, dataGet: 1, dataDelete: 0, failed: [], endActions: ["copy"],
    });
    const after = await expectFeedback(page, cleared, "feedback clears after the external drop");
    outcomes.push({ scenario: "external drop onto child row", helper, screenshot, after, disk: await diskOutcome(files, childDir, fixture.destinationDir) });
  });

  test("external drops onto an ordinary file row and onto background land in the pane folder", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const cases: Array<[string, () => Promise<Point>]> = [
      ["ext-onto-file", () => rowPoint(page, "right", ordinaryName)],
      ["ext-onto-background", () => backgroundPoint(page, "right")],
    ];
    for (const [role, target] of cases) {
      const external = file(role);
      const childBefore = await entries(childDir);
      const { helper, screenshot } = await externalDrop(
        page,
        [external],
        target,
        hovering("Copy", fixture.destinationName, []),
        `external-copy-${role.slice("ext-".length)}-hover`,
      );
      await expectLanded([external], fixture.destinationDir);
      expect(await entries(childDir), `${role}: nothing lands in the child`).toEqual(childBefore);
      expect(await readFile(external.path)).toEqual(external.contents);
      expect(helper).toEqual({ ...helper, dataGet: 1, dataDelete: 0, failed: [], endActions: ["copy"] });
      const after = await expectFeedback(page, cleared, `${role}: feedback clears after the external drop`);
      await expect.poll(() => rowNames(page, '[data-testid="pane-right-rows"] .row')).toContain(external.name);
      outcomes.push({ scenario: `external drop ${role}`, helper, screenshot, after, disk: await diskOutcome([external], fixture.destinationDir, childDir) });
    }
  });

  test("external drop with Shift held still copies", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const external = file("ext-shift");
    const paneBefore = await entries(fixture.destinationDir);
    const { helper, screenshot } = await externalDrop(
      page,
      [external],
      () => rowPoint(page, "right", childName),
      hovering("Copy", childName, [childName]),
      "external-shift-child-hover",
      { shiftKey: true },
    );
    await expectLanded([external], childDir);
    expect(await readFile(external.path), "an external Shift drop keeps the source").toEqual(external.contents);
    expect(await entries(fixture.destinationDir)).toEqual(paneBefore);
    expect(helper).toEqual({ ...helper, dataGet: 1, dataDelete: 0, failed: [], endActions: ["copy"] });
    const after = await expectFeedback(page, cleared, "feedback clears after the external Shift drop");
    outcomes.push({ scenario: "external Shift drop onto child row", helper, screenshot, after, disk: await diskOutcome([external], childDir, fixture.destinationDir) });
  });

  test("feedback clears after Escape, a refused drop onto the source pane, and success", async ({ tauriPage }) => {
    const page = await attach(tauriPage);
    const snapshot = async () => ({
      source: await entries(fixture.sourceDir),
      pane: await entries(fixture.destinationDir),
      child: await entries(childDir),
    });
    const before = await snapshot();

    const escape = file("terminal-escape");
    await beginInternal(page, escape.name, await rowPoint(page, "right", childName));
    const escapeHover = await expectFeedback(page, hovering("Copy", childName, [childName]), "Escape case: feedback shows first");
    await nativeDragInput({ phase: "end" });
    const afterEscape = await expectFeedback(page, cleared, "feedback clears after Escape");

    const refused = file("terminal-refused");
    const gesture = await beginInternal(page, refused.name, await rowPoint(page, "right", childName));
    const refusedHover = await expectFeedback(page, hovering("Copy", childName, [childName]), "refusal case: feedback shows first");
    await nativeDragInput({ phase: "drop", target: await backgroundPoint(page, "left"), scale: gesture.scale });
    const afterRefusal = await expectFeedback(page, cleared, "feedback clears after a drop refused onto the source pane");

    // A later accepted drop is the barrier: anything the two gestures above
    // queued would have run before this one lands.
    const success = file("terminal-success");
    const successGesture = await beginInternal(page, success.name, await rowPoint(page, "right", childName));
    await expectFeedback(page, hovering("Copy", childName, [childName]), "success case: feedback shows first");
    await nativeDragInput({ phase: "drop", ...successGesture });
    await expectLanded([success], childDir);
    const afterSuccess = await expectFeedback(page, cleared, "feedback clears after success");

    expect(await snapshot(), "Escape and the refused drop did no work").toEqual({ ...before, child: [...before.child, success.name].sort() });
    outcomes.push({
      scenario: "terminal paths",
      escape: { hover: escapeHover, after: afterEscape },
      refused: { hover: refusedHover, after: afterRefusal },
      success: { after: afterSuccess, disk: await diskOutcome([success], childDir, fixture.destinationDir) },
      untouched: await diskOutcome([escape, refused], childDir, fixture.destinationDir),
    });
  });
});
