import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const shell = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");

// The drop resolver is currently private shell glue. The DOM regression tests
// its real toolbar entrance; keep both drag lanes on the same target boundary.
// Behavioral spring/availability tests belong to the extracted pure resolver.
it("routes native and pointer drops through the same shell hit-test boundary", () => {
  expect(shell).toMatch(/nativeDrag\.event\(payload,\s*nativeDropTarget\(payload\)\)/);
  expect(shell).toMatch(/pointerDrag\.move\([\s\S]*?nativeDropTarget\(\{x: event\.clientX, y: event\.clientY\}\)/);
  expect(shell).toMatch(/pointerDrag\.up\([^\n]*nativeDropTarget\(\{x: event\.clientX, y: event\.clientY\}\)/);
});
