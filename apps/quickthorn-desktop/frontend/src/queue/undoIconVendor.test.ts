import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { phosphorPaths } from "../icons/phosphor";

const source = readFileSync(
  new URL(
    "../../../../../design/identity/icons/phosphor/arrow-counter-clockwise.svg",
    import.meta.url,
  ),
  "utf8",
);
const generator = readFileSync(
  new URL("../../scripts/vendor-phosphor-icons.mjs", import.meta.url),
  "utf8",
);
const license = readFileSync(
  new URL("../icons/PHOSPHOR-LICENSE", import.meta.url),
  "utf8",
);

describe("vendored undo icon", () => {
  it("is generated from the recorded regular Phosphor source", () => {
    const sourcePath = source.match(/<path d="([^"]+)"/)?.[1];
    expect(sourcePath).toBeDefined();
    expect(phosphorPaths.arrowCounterClockwise).toBe(sourcePath);
    expect(generator).toContain(
      'arrowCounterClockwise: "arrow-counter-clockwise.svg"',
    );
  });

  it("ships through the existing Phosphor MIT license path", () => {
    expect(license).toContain("MIT License");
    expect(license).toContain("Phosphor Icons");
  });
});
