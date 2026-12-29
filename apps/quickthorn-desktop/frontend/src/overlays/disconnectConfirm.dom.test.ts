/** @vitest-environment jsdom */
/**
 * Quality follow-up — Disconnect is confirmed before the workspace is
 * disturbed (NETWORKING "confirm when they would be interrupted, then detach
 * safely"), and cancelling it dispatches nothing at all.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type { Command, ConnectionInfo, Query, QueryResult } from "../generated/api";
import { createConnectionsController } from "./connections";
import { ConnectionsOverlay } from "./ConnectionsOverlay";

const STORAGE: ConnectionInfo = {
  auto_reconnect: false,
  availability: "Available",
  connected: true,
  credential_present: true,
  host: "atheneum.local.",
  id: "c-fixture-storage",
  kind: "smb",
  location_id: "loc:smb:session",
  nickname: "Storage",
  port: 0,
  remote_root: null,
  share: "multimedia",
  username: "",
};

function harness() {
  let list = [{ ...STORAGE }];
  const commands: Command[] = [];
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: list.map((e) => ({ ...e })) };
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    const call = (command as { Execute?: { id: string; args?: Record<string, unknown> } })
      .Execute;
    if (call?.id === "locations.disconnect") {
      list = list.map((entry) =>
        entry.location_id === String(call.args?.id)
          ? { ...entry, connected: false }
          : entry,
      );
    }
    return null;
  });
  return { commands, controller: createConnectionsController({ dispatch, query }) };
}

const dialogPrototype = HTMLDialogElement.prototype as HTMLDialogElement & {
  showModal?: () => void;
  close?: () => void;
};
if (typeof dialogPrototype.showModal !== "function") {
  dialogPrototype.showModal = function showModal(this: HTMLDialogElement) {
    this.open = true;
  };
  dialogPrototype.close = function close(this: HTMLDialogElement) {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
}

const mounted: Array<() => void> = [];
afterEach(() => {
  while (mounted.length > 0) mounted.pop()!();
  document.body.innerHTML = "";
});

function mount(controller: ReturnType<typeof createConnectionsController>) {
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(
      () => ConnectionsOverlay({ controller, onClose: () => undefined }),
      host,
    ),
  );
  return host;
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

async function click(testid: string): Promise<void> {
  const el = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
  expect(el, `missing ${testid}`).not.toBeNull();
  el!.click();
  await settle();
}

describe("confirmed Disconnect", () => {
  it("asks first, and cancelling dispatches nothing", async () => {
    const h = harness();
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-disconnect-Storage");
    expect(
      document.querySelector('[data-testid="connections-disconnect-confirm"]'),
    ).not.toBeNull();
    expect(h.commands).toHaveLength(0);

    await click("connections-disconnect-cancel");
    expect(
      document.querySelector('[data-testid="connections-disconnect-confirm"]'),
    ).toBeNull();
    expect(h.commands).toHaveLength(0);
    expect(h.controller.snapshot().connections[0]?.connected).toBe(true);
  });

  it("detaches the exact mount once confirmed", async () => {
    const h = harness();
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-disconnect-Storage");
    await click("connections-disconnect-confirm-btn");

    expect(h.commands).toEqual([
      {
        Execute: {
          id: "locations.disconnect",
          args: { id: "loc:smb:session" },
        },
      },
    ]);
    expect(h.controller.snapshot().connections[0]?.connected).toBe(false);
  });
});
