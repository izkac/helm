import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const start = styles.indexOf("/* ---- Add network location ---- */");
const end = styles.indexOf("/* ---- Keyboard Help", start);
const modalStyles = start < 0 || end < 0 ? "" : styles.slice(start, end);

describe("AddNetworkLocationOverlay shell styling", () => {
  it("defines the named wide layout with existing design tokens", () => {
    expect(start).toBeGreaterThanOrEqual(0);
    expect(end).toBeGreaterThan(start);
    for (const selector of [
      ".shell-overlay.add-network-location-overlay",
      ".add-network-location-overlay__body",
      ".add-network-location-overlay__address",
      ".add-network-location-overlay__type-field",
      ".add-network-location-overlay__select",
      ".add-network-location-overlay__fields",
      ".add-network-location-overlay__checkbox",
      ".add-network-location-overlay__plan",
      ".add-network-location-overlay__announcement",
      ".add-network-location-overlay__actions",
      ".locations-menu__footer",
    ]) {
      expect(modalStyles).toContain(selector);
    }
    for (const token of [
      "var(--space-1)",
      "var(--space-2)",
      "var(--space-3)",
      "var(--border-subtle)",
      "var(--surface-base)",
      "var(--surface-sunken)",
      "var(--text-secondary)",
      "var(--font-mono)",
    ]) {
      expect(modalStyles).toContain(token);
    }
    expect(modalStyles).toContain(
      "grid-template-columns: minmax(6rem, auto) minmax(0, 1fr);",
    );
  });

  it("collapses field and address rows to one column at narrow widths", () => {
    expect(modalStyles).toContain("@media (max-width: 36rem)");
    expect(modalStyles).toMatch(
      /@media \(max-width: 36rem\)[\s\S]*\.add-network-location-overlay__address,[\s\S]*\.add-network-location-overlay__fields,[\s\S]*\.add-network-location-overlay__plan > div[\s\S]*grid-template-columns: 1fr;/,
    );
  });

  it("does not add decorative effects or literal colors", () => {
    expect(modalStyles).not.toMatch(/(?:linear|radial)-gradient/);
    expect(modalStyles).not.toContain("box-shadow:");
    expect(modalStyles).not.toContain("animation:");
    expect(modalStyles).not.toMatch(/#[0-9a-f]{3,8}\b/i);
  });
});

it("groups form fields without a browser-default fieldset border", () => {
  expect(modalStyles).toMatch(/\.add-network-location-overlay__fieldset\s*\{[^}]*border: 0;/);
  expect(modalStyles).toMatch(/\.add-network-location-overlay__fieldset\s*\{[^}]*gap: var\(--space-3\);/);
});
