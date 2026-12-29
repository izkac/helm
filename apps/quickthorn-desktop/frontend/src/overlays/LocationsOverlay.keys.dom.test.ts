/** @vitest-environment jsdom */
/** The Locations menu filter and keys (review 2026-11-19, NW4, NW5). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

const saved = vi.hoisted(() => ({ connections: [] as unknown[] }));

vi.mock("../api", async (original) => ({
  ...(await original<typeof import("../api")>()),
  query: vi.fn(async (value: unknown) => {
    if (value === "Locations") return { Locations: [] };
    if (value === "Connections") return { Connections: saved.connections };
    return { NetworkCatalogue: { status: "window", rows: [], truncated: false, retained_total: 0, matched_total: 0 } };
  }),
}));

import { LocationsOverlay } from "./LocationsOverlay";

const dialogPrototype = HTMLDialogElement.prototype as HTMLDialogElement & { show?: () => void; close?: () => void };
dialogPrototype.show = function show(this: HTMLDialogElement) { this.open = true; };
dialogPrototype.close = function close(this: HTMLDialogElement) {
  this.open = false;
  this.dispatchEvent(new Event("close"));
};

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.innerHTML = ""; saved.connections = []; });

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => { setTimeout(resolve, 0); });
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

async function mount() {
  const calls = { network: vi.fn(), manage: vi.fn(), confirm: vi.fn(), cancel: vi.fn() };
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => LocationsOverlay({
    pane: "left",
    locationsRevision: 0,
    onConfirm: calls.confirm,
    onNetworkLocation: calls.network,
    onManageSaved: calls.manage,
    onChooseMount: vi.fn(),
    onCancel: calls.cancel,
  }), host);
  await settle();
  const input = host.querySelector<HTMLInputElement>('input[type="search"]')!;
  const type = async (text: string) => {
    input.value = text;
    input.dispatchEvent(new InputEvent("input", { bubbles: true }));
    await settle();
  };
  const press = async (key: string) => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    await settle();
  };
  return { calls, host, input, type, press };
}

describe("the Locations menu and the keyboard", () => {
  it("reaches Connect to server by typing and opens it with Enter", async () => {
    const menu = await mount();
    await menu.type("conn");
    expect(menu.host.querySelector('[data-testid="switcher-browse-network"]')).toBeNull();
    expect(menu.host.querySelector('[data-testid="add-network-location-action"]')).not.toBeNull();
    await menu.press("Enter");
    expect(menu.calls.network).toHaveBeenCalledTimes(1);
  });

  it("opens nothing on Enter when the filter matches nothing", async () => {
    const menu = await mount();
    await menu.type("no such location!");
    expect(menu.host.textContent).toContain("No known location matches.");
    await menu.press("Enter");
    for (const call of Object.values(menu.calls)) expect(call).not.toHaveBeenCalled();
    expect(menu.host.querySelector("dialog")!.open).toBe(true);
  });

  it("hands an unmatched server name to setup without opening a connection", async () => {
    const menu = await mount();
    await menu.type("studio-nas");
    await menu.press("Enter");
    expect(menu.calls.network).toHaveBeenCalledWith(expect.objectContaining({ addressInput: "studio-nas" }));
  });

  it("puts management directly below Trash and reserves the footer for Browse and Connect", async () => {
    const menu = await mount();
    const trash = menu.host.querySelector('[data-testid="switcher-open-trash"]')!;
    expect(trash.nextElementSibling?.getAttribute("data-testid")).toBe("switcher-manage-saved");
    const buttons = menu.host.querySelectorAll(".locations-menu__footer button");
    expect(Array.from(buttons, button => button.textContent?.trim())).toEqual(["Browse network", "Connect…"]);
    await menu.press("ArrowDown");
    await menu.press("Enter");
    expect(menu.calls.manage).toHaveBeenCalledTimes(1);
  });

  it("moves a highlight with the arrows and keeps focus in the filter", async () => {
    const menu = await mount();
    expect(document.activeElement).toBe(menu.input);
    const first = menu.input.getAttribute("aria-activedescendant");
    await menu.press("ArrowDown");
    expect(document.activeElement).toBe(menu.input);
    expect(menu.input.getAttribute("aria-activedescendant")).not.toBe(first);
    expect(menu.host.querySelector('[data-testid="switcher-manage-saved"]')!.hasAttribute("data-location-active")).toBe(true);
    await menu.press("ArrowDown");
    expect(menu.host.querySelector('[data-testid="switcher-browse-network"]')!.hasAttribute("data-location-active")).toBe(true);
    await menu.press("ArrowDown");
    await menu.press("Enter");
    expect(menu.calls.network).toHaveBeenCalledTimes(1);
  });

  it("shows the highlight on a location row and moves it off with the arrows", async () => {
    saved.connections = [{
      id: "c1", nickname: "Dev", kind: "sftp", host: "dev.example", port: 22, username: "me", remote_root: "/",
      auto_reconnect: false, connected: false, credential_present: false, availability: "Unknown",
      location_id: "sftp:me@dev.example:22#/",
    }];
    const menu = await mount();
    const row = menu.host.querySelector<HTMLElement>("[data-row-key]")!;
    expect(row.hasAttribute("data-location-active")).toBe(true);
    expect(menu.input.getAttribute("aria-activedescendant")).toBe(row.id);
    await menu.press("ArrowDown");
    expect(row.hasAttribute("data-location-active")).toBe(false);
    expect(menu.host.querySelector('[data-testid="switcher-open-trash"]')!.hasAttribute("data-location-active")).toBe(true);
  });
});
