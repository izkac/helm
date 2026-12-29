import { describe, expect, it } from "vitest";

import type { PaneChromeSnapshot, SortDirection, SortKey } from "../generated/api";
import { paneSortHeaders, sameSortHeaders, type SortHeaderModel } from "./sortHeaders";

/**
 * `pane-mouse-actions` 3.4, refuted claim KF1: after End on a 10,000-row
 * listing the last row stayed 23px below the viewport. Every bounded window
 * publish rebuilt the four sort-header buttons (fresh model objects each time,
 * and `<For>` matches by identity), and WebKit laid the pane out once with an
 * empty header — 23px of header content missing — clamping the listing's
 * scrollTop to a maximum 23px too small. Header models that show the same
 * thing must compare equal so the panel can keep the rendered buttons.
 */
function chrome(sort_key: SortKey, sort_direction: SortDirection): PaneChromeSnapshot {
  return { breadcrumbs: [], path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", sort_key, sort_direction };
}

describe("sort header reuse across projections", () => {
  it("treats headers for the same sort from a new chrome object as the same headers", () => {
    const first = paneSortHeaders(chrome("Name", "Asc"));
    const republished = paneSortHeaders(chrome("Name", "Asc"));
    expect(republished).not.toBe(first);
    expect(sameSortHeaders(first, republished)).toBe(true);
  });

  it("sees a real sort change as different headers", () => {
    const byName = paneSortHeaders(chrome("Name", "Asc"));
    expect(sameSortHeaders(byName, paneSortHeaders(chrome("Size", "Asc")))).toBe(false);
    expect(sameSortHeaders(byName, paneSortHeaders(chrome("Name", "Desc")))).toBe(false);
    expect(sameSortHeaders(byName, [])).toBe(false);
  });

  it("compares every field a header renders", () => {
    const base = paneSortHeaders(chrome("Ext", "Desc"));
    const fields = ["key", "pressed", "visibleIndicator", "visibleLabel", "accessibleName"] as const;
    for (const field of fields) {
      const changed = base.map((header, index): SortHeaderModel =>
        index === 2 ? ({ ...header, [field]: field === "pressed" ? !header.pressed : `${String(header[field])}~` } as SortHeaderModel) : header,
      );
      expect(sameSortHeaders(base, changed), `a change to ${field} must count`).toBe(false);
    }
  });
});
