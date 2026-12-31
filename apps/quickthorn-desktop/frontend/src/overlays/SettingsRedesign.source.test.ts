/**
 * Source-level DOM contract for the settings redesign (search field, Done
 * footer, theme-tile disclosure, sample listing, `data-setting-id` hooks).
 * Vitest runs in `environment: "node"`, so `.tsx` glue is asserted by reading
 * the files — the same idiom as `AppearanceSectionIconSize.source.test.ts`.
 */
import { existsSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const overlay = readFileSync(new URL("./SettingsOverlay.tsx", import.meta.url), "utf8");
const appearance = readFileSync(new URL("./AppearanceSection.tsx", import.meta.url), "utf8");
const keymap = readFileSync(new URL("./KeymapSection.tsx", import.meta.url), "utf8");
const tools = readFileSync(new URL("./ToolsSection.tsx", import.meta.url), "utf8");
const general = readFileSync(new URL("./GeneralSection.tsx", import.meta.url), "utf8");

const SECTION_SOURCES: readonly { file: string; source: string }[] = [
  { file: "AppearanceSection.tsx", source: appearance },
  { file: "AccentColorSetting.tsx", source: readFileSync(new URL("./AccentColorSetting.tsx", import.meta.url), "utf8") },
  { file: "IconSettings.tsx", source: readFileSync(new URL("./IconSettings.tsx", import.meta.url), "utf8") },
  { file: "KeymapSection.tsx", source: keymap },
  { file: "ToolsSection.tsx", source: tools },
  { file: "GeneralSection.tsx", source: general },
];

/** Contract `data-setting-id` values — one per control in the search index. */
const SETTING_IDS = [
  "appearance.theme",
  "appearance.system-dark-theme",
  "appearance.background",
  "appearance.accent",
  "appearance.density",
  "appearance.icon-size",
  "appearance.icon-sets",
  "appearance.cursor-style",
  "appearance.selection-style",
  "appearance.selection-opacity",
  "appearance.row-hover",
  "appearance.row-hover-color",
  "keymap.preset",
  "keymap.quick_search",
  "keymap.commands",
  "tools.editor",
  "tools.open-created-file-in-editor",
  "tools.terminal",
  "tools.viewer-mode",
  "tools.wrap-f3",
  "tools.wrap-quick-view",
  "general.show-hidden",
  "general.confirm-permanent-delete",
  "general.confirm-trash",
  "general.fn-bar-hidden",
  "general.sort-key",
  "general.sort-direction",
] as const;

function settingIdCount(source: string, id: string): number {
  const patterns = [
    `data-setting-id="${id}"`,
    `data-setting-id={'${id}'}`,
    `data-setting-id={"${id}"}`,
    `data-setting-id={\`${id}\`}`,
  ];
  return patterns.reduce((n, token) => n + (source.split(token).length - 1), 0);
}

describe("SettingsOverlay.tsx redesign hooks", () => {
  it("adds search, polite footer status, and a Done control that uses closeShellDialog", () => {
    expect(overlay).toContain('data-testid="settings-search-input"');
    expect(overlay).toContain('data-testid="settings-search-results"');
    expect(overlay).toContain('data-testid="settings-footer-status"');
    expect(overlay).toContain('aria-live="polite"');
    expect(overlay).toContain('data-testid="settings-done"');
    expect(overlay).toContain("closeShellDialog");
    expect(overlay).toMatch(/SettingsSearchController/);
    expect(overlay).toMatch(/SettingsSaveTracker/);
    expect(overlay).not.toContain('method="dialog"');
  });

  it("keeps the existing Close structural path the guarded e2e specs click", () => {
    expect(overlay).toContain('class="shell-overlay__actions"');
    expect(overlay).toContain('class="shell-overlay__btn"');
    expect(overlay).toContain("closeShellDialog");
    expect(overlay).not.toContain('method="dialog"');
  });
});

describe("AppearanceSection.tsx redesign hooks", () => {
  it("uses radiogroup for the eight choice groups and keeps the theme list a tab stop", () => {
    expect(appearance.match(/role="radiogroup"/g)?.length).toBe(8);
    expect(appearance).toMatch(
      /data-testid="appearance-theme-list"[\s\S]{0,200}tabIndex=\{0\}/,
    );
    expect(appearance).not.toContain("appearance-more-themes");
    expect(appearance).toContain('<details class="appearance-more">');
    expect(appearance).toContain("SampleListing");
    expect(appearance).toMatch(/from ["']\.\/SampleListing\.tsx["']/);
    expect(appearance).toContain('<p class="appearance-choice__label">Density</p>');
    expect(appearance).not.toContain("Row density");
  });

  it("still wires ThemeListController, DensityListController and IconSizeListController", () => {
    expect(appearance).toContain("new ThemeListController");
    expect(appearance).toContain("new DensityListController");
    expect(appearance).toContain("new IconSizeListController");
    expect(appearance).toMatch(
      /data-testid="appearance-theme-list"[\s\S]{0,200}tabIndex=\{0\}/,
    );
  });
});

describe("SampleListing.tsx", () => {
  it("reuses FilePanel row classes and does not mount a live workspace", () => {
    const url = new URL("./SampleListing.tsx", import.meta.url);
    expect(existsSync(url)).toBe(true);
    const sample = readFileSync(url, "utf8");
    expect(sample).toContain('class="row');
    expect(sample).toContain("row--selected");
    expect(sample).toContain("row--cursor");
    expect(sample).not.toContain("../api");
    expect(sample).not.toContain("coreCommandGateway");
    expect(sample).not.toContain("FilePanel");
    expect(sample).not.toContain("createFileTypeIcons");
  });
});

describe("data-setting-id hooks", () => {
  it("places each contract id on exactly one section file", () => {
    for (const id of SETTING_IDS) {
      const hits = SECTION_SOURCES.filter(({ source }) => settingIdCount(source, id) > 0);
      expect(hits, `data-setting-id=${id}`).toHaveLength(1);
      expect(settingIdCount(hits[0]!.source, id)).toBe(1);
    }
  });
});
