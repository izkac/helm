// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createSideButtons, sideButtonCommand, sideUnderPointer } from "./sideButtons";

const BACK = 3;
const FORWARD = 4;

beforeEach(() => {
  document.body.innerHTML = `
    <header id="toolbar"></header>
    <div class="pane-with-tree">
      <aside id="left-tree"></aside>
      <section class="pane" data-side="left"><div id="left-row"></div></section>
    </div>
    <div class="pane-with-tree">
      <section class="pane" data-side="right">
        <div id="right-row"></div>
        <div class="quick-view-host"><p id="preview"></p></div>
      </section>
    </div>`;
});
afterEach(() => { document.body.innerHTML = ""; });

const at = (id: string) => document.getElementById(id)!;

/** Wire the controller to real DOM events, as the shell does. */
function harness() {
  let blocked = false;
  const navigate = vi.fn();
  const buttons = createSideButtons({ blocked: () => blocked, activeSide: () => "left", navigate });
  const listeners = new AbortController();
  const options = { capture: true, signal: listeners.signal };
  window.addEventListener("pointerdown", buttons.press, options);
  window.addEventListener("mousedown", buttons.press, options);
  window.addEventListener("mouseup", buttons.release, options);
  const send = (type: string, id: string, button: number, held = 0) => {
    const event = new MouseEvent(type, { button, buttons: held, bubbles: true, cancelable: true });
    at(id).dispatchEvent(event);
    return event;
  };
  return { navigate, send, setBlocked: (value: boolean) => { blocked = value; }, stop: () => listeners.abort() };
}

describe("sideUnderPointer", () => {
  it("names the pane, including from the folder tree beside it", () => {
    expect(sideUnderPointer(at("left-row"))).toBe("left");
    expect(sideUnderPointer(at("left-tree"))).toBe("left");
    expect(sideUnderPointer(at("right-row"))).toBe("right");
  });

  it("names no pane over shared chrome, Quick View or a missing target", () => {
    expect(sideUnderPointer(at("toolbar"))).toBeNull();
    expect(sideUnderPointer(at("preview"))).toBeNull();
    expect(sideUnderPointer(null)).toBeNull();
    expect(sideUnderPointer(document)).toBeNull();
  });
});

describe("sideButtonCommand", () => {
  it("follows the setting for back and always goes forward in history", () => {
    expect(sideButtonCommand("back", "previous", "file")).toBe("nav.history_back");
    expect(sideButtonCommand("back", "parent", "file")).toBe("nav.parent");
    expect(sideButtonCommand("forward", "previous", "file")).toBe("nav.history_forward");
    expect(sideButtonCommand("forward", "parent", "file")).toBe("nav.history_forward");
  });

  it("goes to the previous place where there is no parent folder", () => {
    for (const route of ["network", "server", "trash"] as const) {
      expect(sideButtonCommand("back", "parent", route)).toBe("nav.history_back");
    }
  });
});

describe("side buttons", () => {
  let h: ReturnType<typeof harness>;
  beforeEach(() => { h = harness(); });
  afterEach(() => h.stop());

  it("navigates once, on release, in the pane under the pointer (Linux and macOS event order)", () => {
    h.send("mousedown", "right-row", BACK);
    expect(h.navigate).not.toHaveBeenCalled();
    h.send("mouseup", "right-row", BACK);
    expect(h.navigate.mock.calls).toEqual([["right", "back"]]);
  });

  it("navigates once with WebView2's pointerdown first, and leaves that event uncancelled", () => {
    // A cancelled pointerdown suppresses the mousedown and mouseup after it.
    expect(h.send("pointerdown", "right-row", FORWARD).defaultPrevented).toBe(false);
    h.send("mousedown", "right-row", FORWARD);
    h.send("mouseup", "right-row", FORWARD);
    expect(h.navigate.mock.calls).toEqual([["right", "forward"]]);
  });

  it("acts on the active pane outside the panes", () => {
    h.send("mousedown", "toolbar", BACK);
    h.send("mouseup", "toolbar", BACK);
    expect(h.navigate.mock.calls).toEqual([["left", "back"]]);
  });

  it("cancels the webview's own page history even when blocked", () => {
    h.setBlocked(true);
    expect(h.send("mousedown", "left-row", BACK).defaultPrevented).toBe(true);
    expect(h.send("mouseup", "left-row", BACK).defaultPrevented).toBe(true);
    expect(h.navigate).not.toHaveBeenCalled();
  });

  it("stays blocked when the menu closed on the press itself", () => {
    h.setBlocked(true);
    h.send("pointerdown", "left-row", BACK);
    h.setBlocked(false);
    h.send("mousedown", "left-row", BACK);
    h.send("mouseup", "left-row", BACK);
    expect(h.navigate).not.toHaveBeenCalled();
  });

  it("ignores a press during a drag and a release without a press", () => {
    h.send("mousedown", "left-row", BACK, 1);
    h.send("mouseup", "left-row", BACK, 1);
    h.send("mouseup", "left-row", FORWARD);
    expect(h.navigate).not.toHaveBeenCalled();
  });

  it("leaves the main buttons alone", () => {
    for (const button of [0, 1, 2]) {
      expect(h.send("mousedown", "left-row", button).defaultPrevented).toBe(false);
      expect(h.send("mouseup", "left-row", button).defaultPrevented).toBe(false);
    }
    expect(h.navigate).not.toHaveBeenCalled();
  });
});
