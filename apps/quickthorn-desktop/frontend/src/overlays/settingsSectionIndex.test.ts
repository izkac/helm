import { describe, expect, it } from "vitest";

import { SETTINGS_SECTIONS, settingsSectionIndex } from "./settings";

describe("settingsSectionIndex", () => {
  it("looks up a named section rather than assuming Appearance is always 0", () => {
    expect(settingsSectionIndex("appearance")).toBe(0);
    expect(settingsSectionIndex("file-colors")).toBe(1);
    expect(settingsSectionIndex("keymap")).toBe(2);
    expect(SETTINGS_SECTIONS[settingsSectionIndex("general")]!.id).toBe("general");
  });
});
