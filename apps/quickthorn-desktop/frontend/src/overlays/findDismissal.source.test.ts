/**
 * workspace-find-redesign task 4.1 — the shell's wiring of the Find
 * dialog's dismissal, read from `main.tsx`: one controller for the workspace
 * session (so a hidden dialog reopens with its state), hide on every
 * dismissal route (never `find.cancel` on close), the background status in
 * the statusbar with Reopen.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

function between(source: string, start: string, end: string): string {
  const from = source.indexOf(start);
  expect(from, `${start} is in main.tsx`).toBeGreaterThan(-1);
  const to = source.indexOf(end, from + start.length);
  expect(to, `${end} follows ${start}`).toBeGreaterThan(from);
  return source.slice(from, to);
}

describe("main.tsx Find dismissal wiring", () => {
  it("builds one Find controller for the workspace session and hands it to the dialog", () => {
    expect(main.match(/createWorkspaceFindController\(\)/g) ?? []).toHaveLength(1);
    const overlay = between(main, "<FindOverlay", "/>");
    expect(overlay).toMatch(/controller=\{findController\}/);
  });

  it("hides on every close route and watches the search in the background", () => {
    const close = between(main, "function closeFindOverlay(", "\n  }\n");
    expect(close).toContain("findController.hide()");
    expect(close).not.toMatch(/cancel:\s*(true|cancelled)/);
    expect(main).not.toMatch(/closeFindOverlay\(true/);
  });

  it("shows the background status in the statusbar with Reopen", () => {
    const statusbar = between(main, '<footer class="statusbar">', "</footer>");
    expect(statusbar).toContain("<FindBackgroundStatus");
    expect(statusbar).toMatch(/onReopen=\{/);
    expect(statusbar).toMatch(/controller=\{findController\}/);
  });
});
