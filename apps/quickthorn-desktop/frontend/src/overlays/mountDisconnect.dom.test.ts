/** @vitest-environment jsdom */
/**
 * Task 5.6 — the manager's Disconnect action is what the person touches. A
 * refused Disconnect must leave the row exactly as core reported it (still
 * connected), show the workspace's operation + affected tabs with a working
 * queue link, and never move keyboard focus to a different record.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import { CoreError } from "../coreError";
import type {
  ApiError,
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import { createConnectionsController } from "./connections";
import { ConnectionsOverlay } from "./ConnectionsOverlay";

function opsError(reason: string): CoreError {
  return new CoreError({ kind: "Ops", reason, target: null, action: null } as ApiError);
}

function busyReason(job: number, tabs: string): string {
  return `Job ${job} uses this share; finish or cancel it in the queue panel `
    + `(\`queue.panel_open\`) before disconnecting (${tabs} would be disturbed)`;
}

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

const COLD: ConnectionInfo = {
  auto_reconnect: false,
  availability: "Unknown",
  connected: false,
  credential_present: false,
  host: "cold.example",
  id: "c-fixture-cold",
  kind: "sftp",
  location_id: "loc:sftp:cold",
  nickname: "cold",
  port: 22,
  remote_root: "/",
  share: null,
  username: "u",
};

function harness(options: { disconnect: "busy" | "detach" }) {
  let list = [{ ...STORAGE }, { ...COLD }];
  const commands: Command[] = [];
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: list.map((entry) => ({ ...entry })) };
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    commands.push(command);
    if (typeof command === "object" && command !== null && "Execute" in command) {
      if (command.Execute.id === "locations.disconnect") {
        if (options.disconnect === "busy") throw opsError(busyReason(5, "left and right pane tab(s)"));
        list = list.map((entry) =>
          entry.location_id === "loc:smb:session" ? { ...entry, connected: false } : entry,
        );
      }
    }
    return null;
  });
  return { controller: createConnectionsController({ query, dispatch }), commands };
}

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

function mount(
  controller: ReturnType<typeof createConnectionsController>,
  props: Record<string, unknown> = {},
) {
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(
      () => ConnectionsOverlay({ controller, onClose: () => undefined, ...props }),
      host,
    ),
  );
  return host;
}

async function settle() {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

async function waitFor(check: () => boolean, label: string): Promise<void> {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    await settle();
    if (check()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`timed out waiting for ${label}`);
}

async function click(testid: string): Promise<void> {
  const el = document.querySelector<HTMLElement>(`[data-testid="${testid}"]`);
  expect(el, `missing ${testid}`).not.toBeNull();
  el!.click();
  await settle();
}

describe("busy mount refusal", () => {
  it("keeps the row connected, shows the operation and tabs, and holds focus on the stable id", async () => {
    const h = harness({ disconnect: "busy" });
    const onOpenQueue = vi.fn();
    mount(h.controller, { onOpenQueue });
    await h.controller.refresh();
    await settle();

    await click("connections-row-Storage");
    await waitFor(
      () => document.activeElement?.getAttribute("data-record-id") === "c-fixture-storage",
      "the selected row to hold focus",
    );

    await h.controller.disconnect("Storage").catch(() => undefined);
    await settle();

    const refusal = document.querySelector('[data-testid="connections-disconnect-refusal"]');
    expect(refusal).not.toBeNull();
    expect(refusal!.textContent).toContain(busyReason(5, "left and right pane tab(s)"));
    expect(
      document.querySelector('[data-testid="connections-disconnect-tabs"]')!.textContent,
    ).toContain("left and right pane tab(s)");
    // No false disconnected state: the workspace never detached this mount.
    expect(
      document.querySelector('[data-testid="connections-row-Storage"]')!.getAttribute("data-connected"),
    ).toBe("true");
    // The keyboard action did not hand focus to a different record.
    expect(document.activeElement?.getAttribute("data-record-id")).toBe("c-fixture-storage");

    await click("connections-disconnect-open-queue");
    expect(onOpenQueue).toHaveBeenCalledWith(5);
  });

  it("View operation addresses the operation core named and Close dismisses the refusal", async () => {
    const h = harness({ disconnect: "busy" });
    const onViewOperation = vi.fn();
    mount(h.controller, { onViewOperation });
    await h.controller.refresh();
    await settle();

    await h.controller.disconnect("Storage").catch(() => undefined);
    await settle();

    await click("connections-disconnect-view-operation");
    expect(onViewOperation).toHaveBeenCalledWith(5);

    await click("connections-disconnect-close");
    expect(document.querySelector('[data-testid="connections-disconnect-refusal"]')).toBeNull();
    expect(h.controller.snapshot().connections.find((e) => e.id === "c-fixture-storage")?.connected).toBe(true);
  });
});

describe("detached mount", () => {
  it("keeps DOM focus on the stable record id when the list rebuilds", async () => {
    const h = harness({ disconnect: "detach" });
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-row-Storage");
    await waitFor(
      () => document.activeElement?.getAttribute("data-record-id") === "c-fixture-storage",
      "the selected row to hold focus",
    );

    await h.controller.disconnect("Storage");
    await settle();

    expect(
      document.querySelector('[data-testid="connections-row-Storage"]')!.getAttribute("data-connected"),
    ).toBe("false");
    await waitFor(
      () => document.activeElement?.getAttribute("data-record-id") === "c-fixture-storage",
      "focus to stay on the disconnected record",
    );
  });
});

describe("Add/Edit entry points", () => {
  it("Add hands off to the shared editor instead of opening a second form", async () => {
    const h = harness({ disconnect: "detach" });
    const onAddLocation = vi.fn();
    mount(h.controller, { onAddLocation });
    await h.controller.refresh();
    await settle();

    await click("connections-new");
    expect(onAddLocation).toHaveBeenCalledTimes(1);
  });

  it("Edit an SMB record hands the shared editor that exact saved record", async () => {
    const h = harness({ disconnect: "detach" });
    const onEditLocation = vi.fn();
    mount(h.controller, { onEditLocation });
    await h.controller.refresh();
    await settle();

    await click("connections-edit-Storage");
    expect(onEditLocation).toHaveBeenCalledWith(
      expect.objectContaining({ id: "c-fixture-storage", nickname: "Storage" }),
    );
  });

  it("offers the same shared-editor route for an SFTP record", async () => {
    const h = harness({ disconnect: "detach" });
    const onEditLocation = vi.fn();
    mount(h.controller, { onEditLocation });
    await h.controller.refresh();
    await settle();

    // RG-3: saved SFTP Edit is the shared editor with the record id, not the
    // manager's own address form.
    await click("connections-edit-cold");
    expect(onEditLocation).toHaveBeenCalledWith(
      expect.objectContaining({ id: "c-fixture-cold", nickname: "cold" }),
    );
  });

  it("keeps a saved record's address read-only in the detail and routes Edit there", async () => {
    const h = harness({ disconnect: "detach" });
    const onEditLocation = vi.fn();
    mount(h.controller, { onEditLocation });
    await h.controller.refresh();
    await settle();
    await click("connections-row-cold");

    const host = document.querySelector<HTMLInputElement>(
      '[data-testid="connections-host"]',
    )!;
    expect(host.readOnly).toBe(true);
    await click("connections-detail-edit");
    expect(onEditLocation).toHaveBeenCalledWith(
      expect.objectContaining({ id: "c-fixture-cold" }),
    );
  });
});
