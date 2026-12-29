/** @vitest-environment jsdom */
/**
 * Task 5.2 (workspace-network-recovery) — the per-record startup reasons in
 * Saved connections: a dismissed count summary erases nothing here, the row
 * names the sanitized reason, and the connect action reads Sign in / Retry
 * as the record's credential state requires. A reconnected record stops
 * showing its stale startup reason.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type { ConnectionInfo, Query, QueryResult } from "../generated/api";
import { createConnectionsController } from "./connections";
import { ConnectionsOverlay } from "./ConnectionsOverlay";

function conn(
  partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">,
): ConnectionInfo {
  return {
    id: partial.id ?? `id-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "box.test",
    port: partial.port ?? 22,
    username: partial.username ?? "me",
    remote_root: partial.remote_root ?? "/",
    share: partial.share,
    auto_reconnect: true,
    availability: "Unknown",
    location_id: partial.location_id ?? "loc:fixture",
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
  };
}

const COLD = conn({ nickname: "cold", credential_present: false });
const DEAD = conn({ nickname: "dead", credential_present: true });

const mounted: Array<() => void> = [];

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

afterEach(() => {
  while (mounted.length > 0) mounted.pop()!();
  document.body.innerHTML = "";
});

async function settle() {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function mount(connections: ConnectionInfo[]) {
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: connections };
    if (q === "RestoreSnapshot") {
      return {
        RestoreSnapshot: {
          generation: 2,
          connected: [],
          reconnect_failures: [
            { nickname: "cold", reason: "no saved credential for this account" },
            { nickname: "dead", reason: "host unreachable" },
          ],
          tab_failures: [],
          pending: 0,
        },
      };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });
  const controller = createConnectionsController({ query, dispatch: async () => null });
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(() => ConnectionsOverlay({ controller, onClose: () => undefined }), host),
  );
  return controller;
}

describe("Saved connections — per-record startup reasons", () => {
  it("shows each failed record's reason and the action its credential state implies", async () => {
    const controller = mount([COLD, DEAD]);
    await controller.refresh();
    await settle();

    expect(
      document.querySelector('[data-testid="connections-restore-failure-cold"]')!.textContent,
    ).toBe("no saved credential for this account");
    expect(
      document.querySelector('[data-testid="connections-restore-failure-dead"]')!.textContent,
    ).toBe("host unreachable");
    expect(
      document.querySelector('[data-testid="connections-connect-cold"]')!.textContent!.trim(),
    ).toBe("Sign in");
    expect(
      document.querySelector('[data-testid="connections-connect-dead"]')!.textContent!.trim(),
    ).toBe("Retry");
  });

  it("hides the stale startup reason once the record is connected", async () => {
    const controller = mount([conn({ nickname: "cold", connected: true, credential_present: true })]);
    await controller.refresh();
    await settle();

    expect(
      document.querySelector('[data-testid="connections-restore-failure-cold"]'),
    ).toBeNull();
  });

  it("keeps a plain Connect label for records without a startup failure", async () => {
    const controller = mount([conn({ nickname: "quiet" })]);
    await controller.refresh();
    await settle();

    expect(
      document.querySelector('[data-testid="connections-connect-quiet"]')!.textContent!.trim(),
    ).toBe("Connect");
    expect(
      document.querySelector('[data-testid="connections-restore-failure-quiet"]'),
    ).toBeNull();
  });
});
