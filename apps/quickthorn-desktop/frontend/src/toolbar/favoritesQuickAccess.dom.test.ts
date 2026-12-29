/** @vitest-environment jsdom */
import { afterEach, expect, it } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { CommandInfo } from "../generated/api";
import { Toolbar } from "./Toolbar";

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

it("favorites quick access toolbar hint selects Ctrl+D after an earlier targeted chord", () => {
  // Additive wire data can already reach this consumer before generated types
  // grow the field. Keep the fixture intact rather than invent an API stub.
  const command = {
    id: "hotlist.go", title: "Favorites", category: "Hotlist", args_schema: {},
    bindings: ["Alt+Shift+H", "Ctrl+D"],
    binding_details: [
      { chord: "Alt+Shift+H", args: { id: "favorite-archive" }, target: { kind: "favorite", id: "favorite-archive", name: "Archive" } },
      { chord: "Ctrl+D", args: null, target: null },
    ],
  } satisfies CommandInfo & { binding_details: unknown[] };
  const host = document.createElement("div");
  document.body.append(host);
  // keyCapFor is private and currently renders only navigation-button hints.
  // Supplying this command through that public prop exercises the actual
  // component's selection logic without exporting or duplicating the helper.
  dispose = render(() => createComponent(Toolbar, {
    commands: [command], menuItems: [], onActivate: () => {}, onOpenAppearance: () => {},
    backCommandId: "hotlist.go", forwardCommandId: "nav.forward", upCommandId: "nav.parent",
    locationsCommandId: "locations.open", hotlistCommandId: "hotlist.go",
    quickViewCommandId: "view.quick_toggle", findCommandId: "find.start",
  }), host);

  const button = host.querySelector('[data-testid="toolbar-nav-back"]');
  expect(button?.getAttribute("title")).toBe("Back (Ctrl+D)");
  expect(button?.getAttribute("aria-label")).toBe("Back (Ctrl+D)");
});
