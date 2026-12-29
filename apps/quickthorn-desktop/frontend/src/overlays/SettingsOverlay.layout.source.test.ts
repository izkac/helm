/**
 * Source-level contract for the settings dialog's sidebar / content / footer
 * layout (workspace-settings-redesign task 2.1). Vitest runs in
 * `environment: "node"`, so the overlay is asserted by reading the file —
 * the same idiom as `AppearanceSectionIconSize.source.test.ts`.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const overlay = readFileSync(new URL("./SettingsOverlay.tsx", import.meta.url), "utf8");
const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("SettingsOverlay.tsx layout hooks", () => {
  it("adds a search field with the pictured placeholder, wired to SettingsSearchController", () => {
    expect(overlay).toContain('data-testid="settings-search-input"');
    expect(overlay).toContain('placeholder="Find a setting..."');
    expect(overlay).toMatch(/SettingsSearchController/);
  });

  it("adds a polite footer status region and a Done control on the existing Close path", () => {
    expect(overlay).toContain('data-testid="settings-footer"');
    expect(overlay).toContain('data-testid="settings-footer-status"');
    expect(overlay).toContain('aria-live="polite"');
    expect(overlay).toContain('data-testid="settings-done"');
    expect(overlay).toContain(">Done<");
    expect(overlay).toContain('class="shell-overlay__actions"');
    expect(overlay).toContain('class="shell-overlay__btn');
    expect(overlay).toContain("closeShellDialog");
    expect(overlay).toContain("function requestClose");
    expect(overlay).not.toContain('method="dialog"');
  });

  it("mounts all six sections through Switch/Match", () => {
    expect(overlay).toContain('when={activeSection() === "appearance"}');
    expect(overlay).toContain('when={activeSection() === "keymap"}');
    expect(overlay).toContain('when={activeSection() === "tools"}');
    expect(overlay).toContain('when={activeSection() === "vcs"}');
    expect(overlay).toContain('when={activeSection() === "general"}');
    expect(overlay).toContain('when={activeSection() === "managed"}');
  });

  it("retries focusSettingWhenPresent after search activation", () => {
    expect(overlay).toMatch(/focusSettingWhenPresent\(/);
  });

  it("passes the SVN setting and write handler to Version control", () => {
    expect(overlay.match(/<VcsSection\b[^>]+/)?.[0]).toContain("svn={props.svnSettings}");
    expect(overlay.match(/<VcsSection\b[^>]+/)?.[0]).toContain("onSvnChange={props.onSvnSettingChange}");
  });

  it("shows each result's description under the label", () => {
    expect(overlay).toContain("{entry.description}");
  });

  it("scrolls the content column internally so Done and search stay reachable", () => {
    expect(overlay).toContain("settings-overlay__scroll");
    const scrollRule = css.match(/\.settings-overlay__scroll\s*\{[^}]+\}/);
    expect(scrollRule?.[0]).toMatch(/overflow(?:-y)?:\s*auto/);
  });
});

describe("settings sidebar surface", () => {
  it("paints the sidebar with --surface-sunken, not --surface-chrome", () => {
    const sidebarRule = css.match(/\.settings-overlay__sidebar\s*\{[^}]+\}/);
    expect(sidebarRule?.[0]).toContain("var(--surface-sunken)");
    expect(sidebarRule?.[0]).not.toContain("var(--surface-chrome)");
  });
});
