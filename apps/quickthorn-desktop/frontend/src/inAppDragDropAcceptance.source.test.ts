import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const fixtureSource = readFileSync(
  new URL("../e2e/helpers/fixture.ts", import.meta.url),
  "utf8",
);
const dragHelperSource = readFileSync(
  new URL("../e2e/helpers/drag.ts", import.meta.url),
  "utf8",
);

describe("packaged WebKit in-app drag acceptance contract", () => {
  it("builds discriminating runtime fixtures in separate source and destination directories", () => {
    expect(fixtureSource).toContain("export interface DragDropFixture");
    expect(fixtureSource).toContain("createDragDropFixture");
    expect(fixtureSource).toContain("randomUUID");
    expect(fixtureSource).toContain("sourceDir");
    expect(fixtureSource).toContain("destinationDir");
    expect(fixtureSource).toContain("sourceFiles");
    expect(fixtureSource).toContain("contents: Buffer");
  });

  it("drives the production DOM through a real native pointer gesture, not a synthetic HTML5 drag", () => {
    // Measures the live rendered geometry of the production DOM (source and
    // destination rows) instead of dispatching events directly at elements.
    expect(dragHelperSource).toContain("getBoundingClientRect");
    expect(dragHelperSource).toContain("page.evaluate");
    // Drives the gesture through real OS input (XTest pointer motion and
    // button events over the packaged window), not a fabricated DragEvent
    // lifecycle.
    expect(dragHelperSource).toContain("nativeDragInput");
    for (const phase of ['phase: "begin"', 'phase: "over"', 'phase: "drop"']) {
      expect(dragHelperSource).toContain(phase);
    }
    expect(dragHelperSource).not.toMatch(/DragEvent|DataTransfer|dispatchEvent|"dragstart"|"dragenter"|"dragover"|"dragend"/);
    // Modifiers still ride along with the gesture.
    expect(dragHelperSource).toContain("ctrlKey");
    expect(dragHelperSource).toContain("shiftKey");
    // The helper drives the product; it never reaches around it.
    expect(dragHelperSource).not.toMatch(/sendCoreCommand|coreCommands|dispatch_command|invoke\(/);
    expect(dragHelperSource).not.toMatch(/writeFile|copyFile|rename\(|rm\(/);
    expect(dragHelperSource).not.toMatch(/waitForTimeout|setTimeout/);
  });
});
