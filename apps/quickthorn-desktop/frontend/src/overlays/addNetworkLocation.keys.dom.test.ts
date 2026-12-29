/** @vitest-environment jsdom */
/** Enter submits the connect form; Save only leaves a clear way out (review 2026-11-19, NW7, NW8). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type { Command, QueryResult } from "../generated/api";
import {
  createAddNetworkLocationDialogController,
  defaultSftpNetworkLocationDraft,
  type NetworkLocationDraft,
} from "./addNetworkLocation";
import { AddNetworkLocationOverlay } from "./AddNetworkLocationOverlay";
import { createConnectionsController } from "./connections";
import { createSmbMountActionGate, createSmbMountAssistanceController } from "./smbMount";

let dispose: (() => void) | undefined;

const dialogPrototype = HTMLDialogElement.prototype as HTMLDialogElement & {
  showModal?: () => void;
  close?: () => void;
};
if (typeof dialogPrototype.showModal !== "function") {
  dialogPrototype.showModal = function showModal(this: HTMLDialogElement) { this.open = true; };
  dialogPrototype.close = function close(this: HTMLDialogElement) {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
}

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
});

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => { setTimeout(resolve, 0); });
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

function mount(draft: Partial<NetworkLocationDraft>) {
  const ids: string[] = [];
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    const call = (command as { Execute?: { id: string } }).Execute;
    if (call) ids.push(call.id);
    return null;
  });
  const connections = createConnectionsController({ query: async () => ({ Connections: [] }), dispatch });
  const dialogController = createAddNetworkLocationDialogController(
    { ...defaultSftpNetworkLocationDraft(), ...draft } as NetworkLocationDraft,
    {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null),
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () => AddNetworkLocationOverlay({ controller: connections, dialogController, onClose: () => undefined }),
    host,
  );
  return { host, ids };
}

const pressEnter = (element: Element) =>
  element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));

describe("the connect form and the keyboard", () => {
  it("offers a protocol choice for a bare host and identifies explicit paths without dispatch", async () => {
    const run = mount({});
    await settle();
    const address = run.host.querySelector<HTMLInputElement>("#network-location-address")!;
    function type(value: string) {
      address.value = value;
      address.dispatchEvent(new Event("input", { bubbles: true }));
    }
    type("studio.invalid");
    expect(run.host.querySelectorAll(".net-choice")).toHaveLength(2);
    pressEnter(address);
    expect(document.activeElement).toBe(run.host.querySelector(".net-choice"));
    type("//studio.invalid/Media");
    expect(run.host.querySelector("#network-location-port")).toBeNull();
    expect(run.host.textContent).toContain("Open Windows share");
    type("sftp://studio.invalid:99999");
    expect(address.getAttribute("aria-invalid")).toBe("true");
    expect(run.host.querySelector("#network-location-host-error")?.textContent).toBeTruthy();
    expect(run.ids).toEqual([]);
  });

  it("connects on Enter in a field when the form is complete", async () => {
    const run = mount({ host: "files.example", username: "alice", nickname: "Files" });
    await settle();
    pressEnter(run.host.querySelector('[data-testid="network-location-address"]')!);
    await settle();
    expect(run.ids).toContain("locations.connect");
  });

  it("does nothing on Enter while the form is incomplete", async () => {
    const run = mount({ host: "", username: "" });
    await settle();
    pressEnter(run.host.querySelector('[data-testid="network-location-address"]')!);
    await settle();
    expect(run.ids).not.toContain("locations.connect");
  });

  it("turns Cancel into a focused Close once Save only has saved", async () => {
    const run = mount({ host: "files.example", username: "alice", nickname: "Files", intent: "save" });
    await settle();
    const close = run.host.querySelector<HTMLButtonElement>('[data-testid="network-location-close"]')!;
    expect(close.textContent?.trim()).toBe("Cancel");
    run.host.querySelector<HTMLButtonElement>('[data-testid="network-location-save-only"]')!.click();
    await settle();
    expect(run.host.textContent).toContain("Saved. Not connected.");
    expect(close.textContent?.trim()).toBe("Close");
    expect(document.activeElement).toBe(close);
  });
});
