import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";
import { stripCssComments } from "../jsxSourceTree";

const component = readFileSync(new URL("./TransferDetails.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const band = readFileSync(new URL("./ActivityRow.tsx", import.meta.url), "utf8");

const detailsCssStart = styles.indexOf("/* ---- transfer details dialog");
const detailsCss = detailsCssStart >= 0 ? styles.slice(detailsCssStart) : "";

describe("TransferDetails — accessible names, values, and state announcements", () => {
  it("copies the band Track progressbar contract onto overall and current-file tracks", () => {
    const track = band.slice(band.indexOf("function Track("), band.indexOf("function RowSlots("));
    expect(track).toContain('role="progressbar"');
    expect(track).toContain("aria-valuemin={0}");
    expect(track).toContain("aria-valuemax={100}");
    expect(track).toContain("aria-valuenow=");
    expect(track).toContain("aria-valuetext=");
    expect(component).toContain('role="progressbar"');
    expect(component).toContain("aria-valuemin={0}");
    expect(component).toContain("aria-valuemax={100}");
    expect(component).toContain("aria-valuenow=");
    expect(component).toContain("aria-valuetext=");
    expect(component).toContain("OVERALL_PROGRESS_LABEL");
    expect(component).toContain("presented().currentFile.label");
    const bars = component.match(/role="progressbar"/g) ?? [];
    expect(bars.length).toBeGreaterThanOrEqual(2);
  });

  it("announces the state pill politely and does not live-announce byte ticks", () => {
    const stateOpen = component.indexOf("transfer-details__state");
    expect(stateOpen).toBeGreaterThan(-1);
    const stateTag = component.slice(stateOpen - 80, stateOpen + 80);
    expect(stateTag).toContain('aria-live="polite"');
    expect(component).not.toMatch(/transfer-details__meta[^>]{0,120}aria-live/);
    expect(component).not.toMatch(/transfer-details__percent[^>]{0,120}aria-live/);
  });

  it("gives every addressed control an accessible name", () => {
    expect(component).toMatch(/aria-label=\{`Copy path \$\{shown\(\)\}`\}/);
    expect(component).toContain('aria-label="Cancel operation"');
    expect(component).toContain('aria-label="Close"');
    expect(component).toMatch(/aria-label=\{action\(\) === "pause" \? "Pause"/);
    expect(component).toMatch(/role="tab"[\s\S]*?aria-label=\{filesTabLabel\(/);
    expect(component).toMatch(/role="tab"[\s\S]*?aria-label=\{issuesTabLabel\(/);
  });
});

describe("TransferDetails — reduced motion and 200% text", () => {
  it("reuses the shared indeterminate keyframes rather than a dialog-only animation that could ignore reduced motion", () => {
    expect(detailsCss).toMatch(
      /\.transfer-details__bar--indeterminate\s*\{[^}]*animation:\s*progress-strip-indeterminate/s,
    );
    expect(detailsCss).not.toMatch(/@keyframes\s+transfer-details/);
    expect(styles).toContain("@media (prefers-reduced-motion: reduce)");
  });

  it("sizes type with rem tokens, never px font sizes or colour literals", () => {
    const declarations = [...stripCssComments(styles).matchAll(/([^{}]+)\{([^{}]*)\}/g)]
      .filter(([, selector]) => /\.transfer-details(?:__|--|[^\w-]|$)/.test(selector ?? ""))
      .map(([, , body]) => body)
      .join("\n");
    expect(declarations).not.toMatch(/font-size:\s*\d+px/);
    expect(declarations).toMatch(/font-size:\s*var\(--text-/);
    expect(declarations).not.toMatch(/#[0-9a-fA-F]{3,8}/);
    expect(declarations).not.toMatch(/\brgb\(|\bhsl\(/);
  });
});

describe("TransferDetails — 1024×768 (64rem): scrolling body, fixed chrome, reachable actions", () => {
  it("keeps header and footer outside the scrolling body, and caps height on the dialog", () => {
    const headerAt = component.indexOf("transfer-details__header");
    const bodyAt = component.indexOf("transfer-details__body");
    const footerAt = component.indexOf("transfer-details__footer");
    expect(headerAt).toBeGreaterThan(-1);
    expect(bodyAt).toBeGreaterThan(headerAt);
    expect(footerAt).toBeGreaterThan(bodyAt);
    // The height cap belongs to the dialog. This rule used to demand a
    // `max-height` on the *body* as well, and the body carried `max-height:
    // 100%` to satisfy it — a percentage against the dialog's own
    // content-derived height, which WebKitGTK resolved to 0 and collapsed the
    // whole dialog to a 144px strip (task 9.1). Measured geometry lives in
    // `e2e/operations-details.spec.ts`; what belongs here is the rule that a
    // percentage maximum must never come back.
    expect(detailsCss).toMatch(/\.shell-overlay\.transfer-details\s*\{[^}]*max-height:/s);
    expect(detailsCss).toMatch(/\.shell-overlay\.transfer-details\s*\{[^}]*height:\s*fit-content;/s);
    expect(detailsCss).not.toMatch(/\.transfer-details__body\s*\{[^}]*max-height:\s*\d+%/s);
    expect(detailsCss).toMatch(/\.transfer-details__body\s*\{[^}]*flex:\s*1 1 auto;/s);
    expect(detailsCss).toMatch(/\.transfer-details__body\s*\{[^}]*min-height:\s*0;/s);
    expect(detailsCss).toMatch(/\.transfer-details__body\s*\{[^}]*overflow:\s*auto;/s);
    expect(detailsCss).toMatch(/\.transfer-details__header\s*\{[^}]*flex:\s*0 0 auto;/s);
    expect(detailsCss).toMatch(/\.transfer-details__footer\s*\{[^}]*flex:\s*0 0 auto;/s);
  });

  it("wraps long paths and does not hide Copy path / Pause / Cancel / Close at 64rem", () => {
    expect(detailsCss).toMatch(/\.transfer-details__route-path\s*\{[^}]*overflow-wrap:\s*anywhere;/s);
    const mediaStart = detailsCss.indexOf("@media (max-width: 64rem)");
    expect(mediaStart).toBeGreaterThan(-1);
    const media = detailsCss.slice(mediaStart);
    expect(media).toMatch(/\.shell-overlay\.transfer-details\s*\{[^}]*max-height:\s*100vh;/s);
    expect(media).toMatch(/\.shell-overlay\.transfer-details\s*\{[^}]*max-width:\s*100vw;/s);
    expect(media).not.toMatch(/\.transfer-details__footer(?:-actions)?\s*\{[^}]*display:\s*none/);
    expect(media).not.toMatch(/\.transfer-details__copy\s*\{[^}]*display:\s*none/);
    expect(media).not.toMatch(/\.shell-overlay__btn\s*\{[^}]*display:\s*none/);
  });
});
