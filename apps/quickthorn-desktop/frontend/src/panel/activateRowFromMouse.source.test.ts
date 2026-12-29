import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

function activateRowFromMouseSource(): string {
  const start = main.indexOf("async function activateRowFromMouse");
  expect(start, "activateRowFromMouse").toBeGreaterThanOrEqual(0);
  const next = main.indexOf("\n  async function ", start + 1);
  expect(next, "function after activateRowFromMouse").toBeGreaterThan(start);
  return main.slice(start, next);
}

describe("desktop native row double-click", () => {
  it("dispatches file.activate with the clicked row identity after the pointer plan", () => {
    const source = activateRowFromMouseSource();
    expect(source).toContain("routePointerFromMouse");
    expect(source).toContain('execute("file.activate"');
    expect(source).toContain("source_id");
    expect(source).toContain("generation");
    expect(source).toContain("index");
    expect(source).toContain("pane");
    expect(source).toContain("tab");
    expect(source).not.toContain('execute("nav.enter")');
  });
});
