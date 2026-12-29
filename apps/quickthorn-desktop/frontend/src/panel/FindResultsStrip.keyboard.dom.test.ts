/** @vitest-environment jsdom */
/**
 * workspace-find-redesign 5.3 finding 12 — Tab on the fed pane's strip.
 *
 * The shell routes every keydown that reaches `window` to core, where a bare
 * Tab is `panel.switch` (TC: Tab switches panes from the file list). Pressed
 * on Edit search or Close results, that switched the active pane instead of
 * moving on, so the strip could be left only backwards. Tab and Shift+Tab on
 * a strip control are ordinary focus moves: they stay out of the shell's key
 * route and keep the browser's default (focus goes to the next control in
 * document order — the strip, then the breadcrumbs, then the rows).
 */
import { render } from "solid-js/web";

import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";

import { FindResultsStrip } from "./FindResultsStrip";

/**
 * A source file beside this test, by plain path (jsdom's URL is not one
 * node:fs accepts; a non-literal argument keeps Vite from rewriting it).
 */
function source(relative: string): string {
  const url = new URL(relative, import.meta.url);
  return readFileSync(decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1"), "utf8");
}

const disposers: Array<() => void> = [];
afterEach(() => {
  while (disposers.length > 0) disposers.pop()!();
  document.body.innerHTML = "";
});

function mountStrip() {
  const host = document.createElement("div");
  document.body.append(host);
  disposers.push(
    render(
      () =>
        FindResultsStrip({
          side: "left",
          location: "/C/hf/proj",
          closing: false,
          onClose: () => undefined,
          onEditSearch: () => undefined,
          children: "*.txt · 6 matches",
        }),
      host,
    ),
  );
  return {
    edit: host.querySelector<HTMLButtonElement>('[data-testid="pane-left-find-edit"]')!,
    close: host.querySelector<HTMLButtonElement>('[data-testid="pane-left-find-close"]')!,
  };
}

/** What the shell's router would receive: its own `window` keydown listener. */
function shellRouter() {
  const routed: string[] = [];
  const listener = (event: KeyboardEvent) => routed.push(`${event.shiftKey ? "Shift+" : ""}${event.key}`);
  window.addEventListener("keydown", listener);
  disposers.push(() => window.removeEventListener("keydown", listener));
  return routed;
}

function press(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  target.dispatchEvent(event);
  return event;
}

describe("5.3 finding 12: Tab on the fed pane's strip moves focus", () => {
  it("keeps Tab and Shift+Tab on Edit search / Close results out of the shell's key route", () => {
    const { edit, close } = mountStrip();
    const routed = shellRouter();
    for (const button of [edit, close]) {
      for (const shiftKey of [false, true]) {
        const event = press(button, "Tab", { shiftKey });
        expect(event.defaultPrevented, "the browser still moves focus").toBe(false);
      }
    }
    expect(routed, "no panel.switch from a strip control").toEqual([]);
  });

  it("still routes every other key, and Tab with a modifier, to the shell", () => {
    const { close } = mountStrip();
    const routed = shellRouter();
    press(close, "F5");
    press(close, "Tab", { ctrlKey: true });
    expect(routed).toEqual(["F5", "Tab"]);
  });

  it("is the shell's router that it keeps Tab from: a bubbling window listener", () => {
    const main = source("../main.tsx");
    expect(main).toContain('window.addEventListener("keydown", (event) => void onKeyDown(event));');
  });
});
