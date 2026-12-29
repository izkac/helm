/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { Toolbar } from "./Toolbar";
import { resolveDropTarget } from "../panel/favoriteDropTargets";
import { routeKeyDown, type KeyboardRouteDeps } from "../keys/keyboardRoute";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); });
it("separates the picker body from the accessible keyboard quick-menu trigger", () => {
  const activate = vi.fn(), open = vi.fn();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(Toolbar, {
    commands: [], menuItems: [], onActivate: activate, onOpenAppearance: () => {},
    onOpenQuickMenu: open, quickMenuOpen: true,
    backCommandId: "back", forwardCommandId: "forward", upCommandId: "up",
    locationsCommandId: "locations", hotlistCommandId: "hotlist.go",
    quickViewCommandId: "quick", findCommandId: "find",
  }), host);
  const group = host.querySelector('[role="group"][aria-label="Favorites"]');
  expect(group).not.toBeNull();
  const [body, chevron] = [...group!.querySelectorAll("button")];
  for (const half of [body!, chevron!]) {
    expect(resolveDropTarget(half.querySelector("svg")!, () => null)).toEqual({ kind: "control" });
  }
  body!.click(); expect(activate).toHaveBeenCalledWith("hotlist.go");
  expect(chevron!.dataset.testid).toBe("toolbar-hotlist-quick-menu");
  expect(chevron!.getAttribute("aria-haspopup")).toBe("menu");
  expect(chevron!.getAttribute("aria-expanded")).toBe("true");
  expect(chevron!.getAttribute("aria-controls")).toBe("favorites-quick-menu");
  const leaked = vi.fn(); host.addEventListener("keydown", leaked);
  for (const key of ["Enter", " ", "ArrowDown", "ArrowUp"]) {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    chevron!.dispatchEvent(event); expect(event.defaultPrevented).toBe(true);
  }
  expect(open.mock.calls.map(call => call[1])).toEqual(["first", "first", "first", "last"]);
  expect(leaked).not.toHaveBeenCalled();
});
it("paints only the half whose own picker or quick menu is expanded", () => {
  const host = document.createElement("div"); document.body.append(host);
  let setPicker!: (value: boolean) => void, setQuick!: (value: boolean) => void;
  dispose = render(() => {
    const [picker, pickerOpen] = createSignal(false), [quick, quickOpen] = createSignal(false);
    setPicker = pickerOpen; setQuick = quickOpen;
    return createComponent(Toolbar, {
      commands: [], menuItems: [], onActivate: vi.fn(), onOpenAppearance: () => {},
      get favoritesPickerOpen() { return picker(); }, get quickMenuOpen() { return quick(); },
      backCommandId: "back", forwardCommandId: "forward", upCommandId: "up",
      locationsCommandId: "locations", hotlistCommandId: "hotlist.go",
      quickViewCommandId: "quick", findCommandId: "find",
    });
  }, host);
  const body = host.querySelector('[data-testid="toolbar-hotlist-go"]')!, chevron = host.querySelector('[data-testid="toolbar-hotlist-quick-menu"]')!;
  expect(body.getAttribute("aria-haspopup")).toBe("dialog");
  expect(body.getAttribute("aria-expanded")).toBe("false");
  setPicker(true); expect(body.getAttribute("aria-expanded")).toBe("true"); expect(chevron.getAttribute("aria-expanded")).toBe("false");
  setPicker(false); setQuick(true); expect(body.getAttribute("aria-expanded")).toBe("false"); expect(chevron.getAttribute("aria-expanded")).toBe("true");
});

for (const key of ["Enter", " "]) {
  for (const modifier of [undefined, "ctrlKey", "altKey", "shiftKey", "metaKey"] as const) {
    it(`G5-R1 body ${modifier ?? "bare"} ${JSON.stringify(key)} preserves its native and workspace ownership`, async () => {
      const activate = vi.fn(), open = vi.fn();
      dispose = render(() => createComponent(Toolbar, {
        commands: [], menuItems: [], onActivate: activate, onOpenAppearance: vi.fn(), onOpenQuickMenu: open,
        backCommandId: "back", forwardCommandId: "forward", upCommandId: "up",
        locationsCommandId: "locations", hotlistCommandId: "hotlist.go",
        quickViewCommandId: "quick", findCommandId: "find",
      }), document.body);
      const feed = vi.fn(async () => ({ kind: "unbound" as const, sequence: [] }));
      const deps: KeyboardRouteDeps = {
        overlays: () => ({ introOpen: false, namePromptOpen: false, paletteOpen: false, helpOpen: false,
          hotlistOpen: false, historyOpen: false, locationsOpen: false, settingsOpen: false,
          viewerOpen: false, findOpen: false, multiRenameOpen: false, connectionsOpen: false, contextMenuOpen: false }),
        activeTab: () => 27, gate: { mark: () => ({ tab: 27, executions: 0, invalidations: 0 }),
          pending: () => null, request: () => false, noteExecution: vi.fn() },
        feed, setPending: vi.fn(), onExecuted: vi.fn(), onFailed: vi.fn(), onUnbound: vi.fn(),
        onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onNeedsHotlist: vi.fn(),
      };
      const routes: Promise<void>[] = [];
      const listener = (event: KeyboardEvent) => { routes.push(routeKeyDown(event, deps)); };
      window.addEventListener("keydown", listener);
      try {
        const body = document.querySelector<HTMLButtonElement>('[data-testid="toolbar-hotlist-go"]')!;
        body.focus();
        const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true,
          ...(modifier ? { [modifier]: true } : {}) });
        body.dispatchEvent(event); await Promise.all(routes);
        expect(activate).not.toHaveBeenCalled(); expect(open).not.toHaveBeenCalled();
        if (modifier) {
          expect(feed).toHaveBeenCalledExactlyOnceWith(event);
        } else {
          expect(event.defaultPrevented, "the real browser must retain the button default").toBe(false);
          expect(feed, "body activation must not reach file activation or pane selection").not.toHaveBeenCalled();
          // jsdom has no keyboard button default. Actual native runs prove it;
          // invoking that click here proves the unchanged single onClick route.
          body.click(); expect(activate).toHaveBeenCalledExactlyOnceWith("hotlist.go");
          expect(open).not.toHaveBeenCalled();
        }
      } finally { window.removeEventListener("keydown", listener); }
    });
  }
}
