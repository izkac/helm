import { describe, expect, it } from "vitest";

import { trackLabelText } from "./trackLabel";

describe("trackLabelText — every unfinished row's track carries a clear label", () => {
  it("known progress reads its percentage", () => {
    expect(trackLabelText({ kind: "known", percent: 42 })).toBe("42%");
  });

  it("fresh queued work reads 'Not started', never a stray leftover percentage", () => {
    expect(trackLabelText({ kind: "not-started" })).toBe("Not started");
  });

  it("an unknown total reads a clearly labelled indeterminate state", () => {
    expect(trackLabelText({ kind: "indeterminate" })).toBe("Indeterminate");
  });
});
