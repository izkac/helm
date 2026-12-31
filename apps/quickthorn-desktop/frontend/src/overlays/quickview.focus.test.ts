/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { isQuickViewPreviewFocusTarget, quickViewReaderAction } from "./quickview";

const el = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;
beforeEach(() => {
  document.body.innerHTML = `
    <div data-testid="pane-left-rows" tabindex="0"></div>
    <div class="folder-tree"><div data-testid="tree" tabindex="0"></div></div>
    <div data-testid="viewer-scroller" data-preview-body tabindex="0"></div>
    <div data-testid="quick-view" tabindex="-1">
      <button data-testid="expand"></button><input data-testid="quick-view-search-input" />
      <div data-testid="quick-view-git-diff" tabindex="0"></div>
      <div data-testid="quick-view-image-frame" data-preview-body tabindex="0"></div>
      <div data-testid="quick-view-scroller" data-preview-body tabindex="0"><p data-testid="line"></p></div>
    </div>`;
});
afterEach(() => { document.body.innerHTML = ""; });

describe("isQuickViewPreviewFocusTarget", () => {
  it.each(["quick-view-scroller", "line", "quick-view-image-frame", "quick-view-git-diff", "quick-view"])(
    "is true for %s", (id) => expect(isQuickViewPreviewFocusTarget(el(id))).toBe(true));

  it.each(["expand", "quick-view-search-input", "viewer-scroller", "pane-left-rows"])(
    "is false for %s", (id) => expect(isQuickViewPreviewFocusTarget(el(id))).toBe(false));

  it("is false for a target with no closest() (not an Element)", () => {
    expect(isQuickViewPreviewFocusTarget(null)).toBe(false);
    expect(isQuickViewPreviewFocusTarget(undefined)).toBe(false);
    expect(isQuickViewPreviewFocusTarget({})).toBe(false);
  });
});

describe("quickViewReaderAction", () => {
  const tab = new Set(["Tab"]);
  const act = (id: string, init: KeyboardEventInit, chords = tab) => {
    const target = el(id);
    const event = new KeyboardEvent("keydown", init);
    Object.defineProperty(event, "target", { value: target });
    return quickViewReaderAction(event, chords);
  };

  it("enters from the list and leaves from the preview with the pane switch key", () => {
    expect(act("pane-left-rows", { key: "Tab" })).toBe("enter");
    expect(act("expand", { key: "Tab" })).toBe("enter");
    expect(act("quick-view-scroller", { key: "Tab" })).toBe("leave");
  });

  it("follows a rebound pane switch key instead of assuming Tab", () => {
    const rebound = new Set(["F12"]);
    expect(act("pane-left-rows", { key: "F12" }, rebound)).toBe("enter");
    expect(act("quick-view-scroller", { key: "F12" }, rebound)).toBe("leave");
    expect(act("pane-left-rows", { key: "Tab" }, rebound)).toBeNull();
  });

  it("does not bounce while the key is held", () => {
    expect(act("quick-view-scroller", { key: "Tab", repeat: true })).toBe("ignore");
    expect(act("pane-left-rows", { key: "Tab", repeat: true })).toBe("ignore");
  });

  it("leaves the folder tree's own exit key alone", () => {
    expect(act("tree", { key: "Tab" })).toBeNull();
  });

  it("changes file with bare N and P only while reading", () => {
    expect(act("quick-view-scroller", { key: "n" })).toBe("next");
    expect(act("quick-view", { key: "p" })).toBe("previous");
    expect(act("quick-view-scroller", { key: "p", ctrlKey: true })).toBeNull();
    expect(act("quick-view-scroller", { key: "N", shiftKey: true })).toBeNull();
    expect(act("pane-left-rows", { key: "n" })).toBeNull();
    expect(act("quick-view-search-input", { key: "n" })).toBeNull();
  });
});
