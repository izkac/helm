/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { Toolbar } from "./Toolbar";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

function mount(onOpenSvnChanges?: () => void) {
  const activate = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(Toolbar, {
    commands: [], menuItems: [], onActivate: activate, onOpenAppearance: () => {}, onOpenSvnChanges,
    backCommandId: "back", forwardCommandId: "forward", upCommandId: "up",
    locationsCommandId: "locations", hotlistCommandId: "hotlist.go",
    quickViewCommandId: "quick", findCommandId: "find",
  }), host);
  host.querySelector<HTMLButtonElement>('[data-testid="toolbar-tools-menu"]')!.click();
  return { host, activate };
}

const svnItem = '[data-testid="toolbar-tools-menu-vcs-svn-changes"]';

it("opens SVN Changes from Tools without routing it as a registry command", () => {
  const open = vi.fn();
  const { host, activate } = mount(open);
  const item = host.querySelector<HTMLButtonElement>(svnItem);
  expect(item?.textContent).toBe("SVN Changes");
  expect(host.textContent).toContain("Version control");
  item!.click();
  expect(open).toHaveBeenCalledTimes(1);
  expect(activate).not.toHaveBeenCalled();
  expect(host.querySelector('[data-testid="toolbar-tools-popover"]')).toBeNull();
  expect([...host.querySelectorAll(".toolbar__label")].map(label => label.textContent)).not.toContain("SVN Changes");
});

it("leaves SVN Changes out of Tools when SVN integration is off", () => {
  const { host } = mount();
  expect(host.querySelector(svnItem)).toBeNull();
});
