/** @vitest-environment jsdom */
import { render } from "solid-js/web";
import { expect, it, vi } from "vitest";

import { ContextMenu } from "./ContextMenu";

it("suppresses the browser menu when the same right-click reaches Quickthorn's open popup", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const onDismiss = vi.fn();
  const onActivate = vi.fn();
  const dispose = render(
    () => ContextMenu({
      anchor: { x: 10, y: 10 },
      entries: [{ kind: "command", id: "file.activate", title: "Open", shortcut: "", testId: "open" }],
      origin: host,
      onActivate,
      onDismiss,
    }),
    host,
  );
  try {
    const item = document.querySelector('[role="menuitem"]');
    expect(item).not.toBeNull();
    // The pane already opened its menu on mouse-down. The browser can send
    // the remaining contextmenu event to the popup instead of the pane row.
    const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 });
    item?.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(onActivate).not.toHaveBeenCalled();
    expect(onDismiss).not.toHaveBeenCalled();
  } finally {
    dispose();
    host.remove();
  }
});
