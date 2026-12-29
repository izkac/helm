import { expect, it } from "vitest";
import { contentTotal } from "./parentEntry";
import { sectionLayout } from "./folderSections";
import { pageRowCount, scrollTopWithinRows, scrollTopToRevealCursor, windowFor } from "./window";

it("maps virtual rows across consecutive folded sections without making headers cursor positions", () => {
  const sections = sectionLayout([2, 5, 6, 200].map((count, i) => ({
    count, collapsed: i === 1 || i === 2, bytes: 0, label: String(i),
  })), true);
  expect(contentTotal({ total: 202, sections: { groups: sections.headings } }, 0)).toBe(213);
  expect(sections.slots).toBe(207);
  expect(sections.slotOf(0)).toBe(0);
  expect(sections.slotOf(3)).toBe(7);
  expect(sections.label(3)).toBe("3");
  for (let entry = 0; entry < 203; entry++) {
    expect(sections.entryAt(sections.slotOf(entry))).toBe(entry);
  }
  const viewport = { sections, rowHeightPx: 20, heightPx: 100, scrollTopPx: 0 };
  expect(scrollTopToRevealCursor(202, viewport, 203)).toBe(4040);
  expect(windowFor({ ...viewport, scrollTopPx: 2080 }, 203).offset).toBe(60);
});

it("retains all headings when the root has no visible entries", () => {
  const sections = sectionLayout([{ label: "Today", count: 8, bytes: 42, collapsed: true }], false);
  expect(sections.slots).toBe(1);
  expect(sections.entryAt(0)).toBe(0);
  expect(contentTotal({ total: 0, sections: { groups: sections.headings } }, 0)).toBe(8);
});

it("can glide to both ends across consecutive folded headings", () => {
  const sections = sectionLayout([1, 1, 10, 1, 1].map((count, i) => ({
    count, collapsed: i !== 2, bytes: 0, label: String(i),
  })), false);
  const viewport = { sections, rowHeightPx: 20, heightPx: 100, scrollTopPx: 0 };
  const held = { offset: 0, len: 10 };
  expect(scrollTopWithinRows(0, viewport, held, 10)).toBe(0);
  expect(scrollTopWithinRows(200, viewport, held, 10)).toBe(200);
});

it("reserves the pinned header when paging and revealing in a short pane", () => {
  const sections = sectionLayout([{ label: "Today", count: 20, bytes: 0, collapsed: false }], false);
  const viewport = { sections, rowHeightPx: 20, heightPx: 100, scrollTopPx: 100 };
  expect(pageRowCount(viewport)).toBe(4);
  expect(scrollTopToRevealCursor(4, { ...viewport, heightPx: 40 }, 20)).toBe(80);
  expect(scrollTopToRevealCursor(6, { ...viewport, heightPx: 40 }, 20)).toBe(120);
});
