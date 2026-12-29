/** @vitest-environment jsdom */
// Git Changes opens from Tools → Version control, and only while Git integration
// is on; the toolbar row itself stays within its measured width budget.
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { Toolbar } from "./Toolbar";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

function mount(onOpenGitChanges?: () => void) {
  const activate = vi.fn();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(Toolbar, {
    commands: [], menuItems: [], onActivate: activate, onOpenAppearance: () => {}, onOpenGitChanges,
    backCommandId: "back", forwardCommandId: "forward", upCommandId: "up",
    locationsCommandId: "locations", hotlistCommandId: "hotlist.go",
    quickViewCommandId: "quick", findCommandId: "find",
  }), host);
  host.querySelector<HTMLButtonElement>('[data-testid="toolbar-tools-menu"]')!.click();
  return { host, activate };
}

it("opens Git Changes from Tools without routing it as a registry command", () => {
  const open = vi.fn();
  const { host, activate } = mount(open);
  const item = host.querySelector<HTMLButtonElement>('[data-testid="toolbar-tools-menu-vcs-git-changes"]');
  expect(item?.textContent).toBe("Git Changes");
  expect(host.textContent).toContain("Version control");
  item!.click();
  expect(open).toHaveBeenCalledTimes(1);
  expect(activate).not.toHaveBeenCalled();
  expect(host.querySelector('[data-testid="toolbar-tools-popover"]')).toBeNull();
  expect([...host.querySelectorAll(".toolbar__label")].map(label => label.textContent)).not.toContain("Git Changes");
});

it("leaves Version control out of Tools while Git integration is off", () => {
  const { host } = mount(undefined);
  expect(host.querySelector('[data-testid="toolbar-tools-menu-vcs-git-changes"]')).toBeNull();
  expect(host.textContent).not.toContain("Version control");
});
