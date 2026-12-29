import { describe, expect, it } from "vitest";

import { formatBytes } from "./format";
import { paneSelectionSummary } from "./paneFooter";

describe("paneSelectionSummary", () => {
  it("names the listing total when nothing is selected", () => {
    expect(
      paneSelectionSummary({
        listingTotal: 8,
        summary: {
          selected_count: 0,
          hidden_selected_count: 0,
          known_bytes: 0,
          unknown_size_count: 0,
        },
      }),
    ).toBe("8 items");
    expect(
      paneSelectionSummary({
        listingTotal: 1,
        summary: {
          selected_count: 0,
          hidden_selected_count: 0,
          known_bytes: 0,
          unknown_size_count: 0,
        },
      }),
    ).toBe("1 item");
  });

  it("formats core selected count, hidden marks, known bytes and unknown sizes from the fixture", () => {
    const files = [{ size: 142 * 1024 }, { size: 106 * 1024 }];
    const summary = {
      selected_count: 4321,
      hidden_selected_count: 19,
      known_bytes: files.reduce((sum, file) => sum + file.size, 0),
      unknown_size_count: 4,
    };
    const mountedSelected = 87;
    const text = paneSelectionSummary({ listingTotal: 5000, summary });

    expect(text).toContain(`${summary.selected_count} items selected`);
    expect(text).toContain(`${summary.hidden_selected_count} hidden`);
    expect(text).toContain(formatBytes(summary.known_bytes));
    expect(text).toContain(`${summary.unknown_size_count} unknown sizes`);
    expect(text).not.toContain(`${mountedSelected} items selected`);
    expect(text).not.toBe("5000 items");
  });

  it("does not invent a byte total when every selected size is unknown", () => {
    const summary = {
      selected_count: 3,
      hidden_selected_count: 0,
      known_bytes: 0,
      unknown_size_count: 3,
    };
    const text = paneSelectionSummary({ listingTotal: 12, summary });
    expect(text).toContain(`${summary.selected_count} items selected`);
    expect(text).toContain(`${summary.unknown_size_count} unknown sizes`);
    expect(text).not.toContain(formatBytes(0));
  });

  it("singularizes a one-item selection and one unknown size", () => {
    const summary = {
      selected_count: 1,
      hidden_selected_count: 1,
      known_bytes: 12,
      unknown_size_count: 1,
    };
    const text = paneSelectionSummary({ listingTotal: 9, summary });
    expect(text).toContain("1 item selected");
    expect(text).toContain(`${summary.hidden_selected_count} hidden`);
    expect(text).toContain(formatBytes(summary.known_bytes));
    expect(text).toContain("1 unknown size");
    expect(text).not.toContain("unknown sizes");
  });
});
