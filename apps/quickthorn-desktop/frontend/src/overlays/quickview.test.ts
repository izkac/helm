import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import {
  inactiveSide,
  isQuickViewEditableShortcut,
  isQuickViewPaneExpandShortcut,
  paneShowsQuickView,
  routeQuickViewLocalShortcut,
} from "./quickview";

const paneSource = readFileSync(new URL("./QuickViewPane.tsx", import.meta.url), "utf8");
const mainSource = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const compact = (text: string) => text.replace(/\s+/g, "");

describe("quick-view pane arithmetic", () => {
  it("renders in the inactive pane only while enabled", () => {
    expect(paneShowsQuickView(true, "right", "left")).toBe(true);
    expect(paneShowsQuickView(true, "left", "left")).toBe(false);
    expect(paneShowsQuickView(false, "right", "left")).toBe(false);
    expect(paneShowsQuickView(true, "left", "right")).toBe(true);
  });

  it("inactiveSide flips the active side", () => {
    expect(inactiveSide("left")).toBe("right");
    expect(inactiveSide("right")).toBe("left");
  });
});

describe("viewer_search_shortcuts", () => {
  const event = (key: string, modifiers: Partial<KeyboardEvent> = {}) => {
    let prevented = 0;
    return {
      value: {
        key,
        ctrlKey: false,
        shiftKey: false,
        altKey: false,
        metaKey: false,
        preventDefault: () => {
          prevented += 1;
        },
        ...modifiers,
      } as KeyboardEvent,
      prevented: () => prevented,
    };
  };

  it("opens quick-view goto locally but leaves both search chords to core ownership", () => {
    const opened: string[] = [];
    const goto = event("g", { ctrlKey: true });
    expect(routeQuickViewLocalShortcut(goto.value, () => opened.push("goto"))).toBe(true);
    expect(goto.prevented()).toBe(1);
    expect(opened).toEqual(["goto"]);

    const paneFilter = event("f", { ctrlKey: true });
    expect(routeQuickViewLocalShortcut(paneFilter.value, () => opened.push("wrong"))).toBe(false);
    expect(paneFilter.prevented()).toBe(0);
    const quickSearch = event("f", { ctrlKey: true, shiftKey: true });
    expect(routeQuickViewLocalShortcut(quickSearch.value, () => opened.push("wrong"))).toBe(false);
    expect(opened).toEqual(["goto"]);
  });

  it("claims Ctrl+Shift+Q for the mounted reader", () => {
    const chord = event("Q", { ctrlKey: true, shiftKey: true });
    let expanded = false;
    expect(routeQuickViewLocalShortcut(chord.value, () => {}, () => { expanded = true; })).toBe(true);
    expect(expanded).toBe(true);
    expect(chord.prevented()).toBe(1);
  });

  it("recognizes Left Alt+Enter in the source pane without taking AltGr or modified Enter", () => {
    const altEnter = event("Enter", { altKey: true }).value;
    expect(isQuickViewPaneExpandShortcut(altEnter, false)).toBe(true);
    expect(isQuickViewPaneExpandShortcut(altEnter, true)).toBe(false);
    for (const modifiers of [
      { altKey: false }, { ctrlKey: true }, { shiftKey: true }, { metaKey: true },
      { repeat: true }, { getModifierState: (key: string) => key === "AltGraph" },
    ]) {
      expect(isQuickViewPaneExpandShortcut({ ...altEnter, ...modifiers }, false)).toBe(false);
    }
    expect(isQuickViewPaneExpandShortcut(event("x", { altKey: true }).value, false)).toBe(false);
  });

  it("allows only Quick View's search input to hand Ctrl+G to the local route", () => {
    const target = (testId: string) => ({
      getAttribute: (name: string) => (name === "data-testid" ? testId : null),
    });

    expect(
      isQuickViewEditableShortcut({
        key: "g",
        ctrlKey: true,
        target: target("quick-view-search-input"),
      }),
    ).toBe(true);
    expect(
      isQuickViewEditableShortcut({
        key: "g",
        ctrlKey: true,
        target: target("find-name-input"),
      }),
    ).toBe(false);
    expect(
      isQuickViewEditableShortcut({
        key: "g",
        ctrlKey: true,
        target: target("settings-search-input"),
      }),
    ).toBe(false);
  });

  it("routes successful core quick-search execution to the mounted controller only", () => {
    expect(compact(mainSource)).toContain(
      'if(id==="view.quick_search_open"){quickViewController?.openSearch();return;}',
    );
    expect(compact(mainSource)).toContain(
      "onQuickViewControllerReady={(controller)=>(quickViewController=controller)}",
    );
    expect(compact(mainSource)).toContain(
      "allowEditableTarget:(keyEvent)=>quickViewEnabled()&&isQuickViewEditableShortcut(keyEvent)",
    );
    expect(compact(mainSource)).toContain(
      'if(id==="ui.quick_filter_open"){focusQuickFilter(resolveActiveSide());return;}',
    );
    expect(compact(paneSource)).toContain("props.onControllerReady?.(controller)");
    // Failures take KeyboardRoute.onFailed and never call handleExecutedCommand.
    const failedRoute = compact(mainSource).match(/onFailed:\(message,pane,error,args\)=>\{(.*?)\},onUnbound:/)?.[1];
    expect(failedRoute).toBeDefined();
    expect(failedRoute).toContain("if(!args)discardCursorPreview(pane??resolveActiveSide())");
    expect(failedRoute).toContain("setMessage(message)");
    expect(failedRoute).not.toContain("handleExecutedCommand(");
    expect(failedRoute).not.toContain("openSearch(");
    expect(compact(mainSource)).not.toContain('if(message.includes("quick_search"))');
  });

  it("offers quick-view Ctrl+G through the guarded global keyboard route", () => {
    expect(compact(mainSource)).toContain(
      "routeLocalShortcut:(keyEvent)=>quickViewEnabled()&&quickViewController!=null&&routeQuickViewLocalShortcut(keyEvent,()=>quickViewController?.openGoto(),",
    );
    expect(compact(mainSource)).not.toContain(
      "asyncfunctiononKeyDown(event:KeyboardEvent){if(quickViewEnabled()",
    );
  });
});

/**
 * Review F6b: the rewrite dropped the old controller suite; the behavior
 * that suite pinned lives elsewhere now (filePreview.test.ts for windows /
 * errors), but two shell guarantees deserve their own pins:
 */
describe("quick-view shell guarantees (source pins)", () => {
  const pane = paneSource;
  const main = mainSource;

  it("keeps split Quick View outside the shell's modal suppression set", () => {
    // No suppression wiring — prose may mention the word; imports may not.
    expect(pane).not.toContain('from "./suppress"');
    expect(pane).not.toContain("shouldSuppressChords");
    // And the shell's suppression set never consults quick-view state.
    const suppressBlock = main.slice(
      main.indexOf("shouldSuppressChords({"),
      main.indexOf("})", main.indexOf("shouldSuppressChords({")),
    );
    expect(suppressBlock).not.toContain("quickView");
  });

  it("the toggle resets the reload revision instead of bumping it", () => {
    expect(compact(main)).toContain(
      'if(id==="view.quick_toggle"){setQuickViewRevision(0);voidrefetch();return;}',
    );
    expect(compact(main)).toContain(
      "if(quickViewEnabled()){setQuickViewRevision((n)=>n+1);}",
    );
  });

  it("heals a restored missing session on listing invalidation without polling on a timer", () => {
    expect(compact(pane)).not.toContain("setTimeout(()=>controller.attachDebounced()");
    expect(compact(main)).toContain(
      "if(quickViewEnabled()&&tab===activeTabId()){voidquickViewController?.refreshMissing();}",
    );
    expect(compact(main)).toContain(
      "if(quickViewEnabled())voidquickViewController?.refreshMissing();",
    );
  });
});
