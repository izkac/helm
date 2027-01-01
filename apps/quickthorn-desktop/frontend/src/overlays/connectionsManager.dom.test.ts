/** @vitest-environment jsdom */
/**
 * Task 5.5 — the manager's list/detail chrome is what the person actually
 * touches: the detail pane follows the selected record, Forget asks before it
 * acts, and DOM focus stays on the stable record id after the list is rebuilt
 * from a fresh query (a controller snapshot can carry `focusId` while the
 * rendered rows still lose the keyboard, which is the regression this guards).
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type {
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import {
  createConnectionsController,
  type ConnectionsController,
} from "./connections";
import { ConnectionsOverlay } from "./ConnectionsOverlay";

function conn(
  partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">,
): ConnectionInfo {
  return {
    id: partial.id ?? `id-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "127.0.0.1",
    port: partial.port ?? 22,
    username: partial.username ?? "quickthorn",
    remote_root: partial.remote_root ?? "/",
    share: partial.share,
    auto_reconnect: false,
    availability: "Unknown",
    location_id: partial.location_id ?? "loc:fixture",
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
  };
}

const COLD = conn({ id: "c-cold", nickname: "cold", host: "cold.example", username: "u" });
const WARM = conn({
  id: "c-warm",
  nickname: "warm",
  host: "warm.example",
  port: 2222,
  username: "w",
  credential_present: true,
});

function harness(initial: ConnectionInfo[]) {
  let list = [...initial];
  const commands: Command[] = [];
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") return { Connections: [...list] };
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });
  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    if (typeof c === "object" && c !== null && "Execute" in c) {
      const args = c.Execute.args;
      if (c.Execute.id === "connections.forget" && args) {
        list = list.filter((entry) => entry.id !== String(args.id));
      }
      if (c.Execute.id === "connections.update" && args) {
        const id = String(args.id);
        list = list.map((entry) =>
          entry.id === id
            ? { ...entry, nickname: (args.nickname as string) ?? entry.nickname }
            : entry,
        );
      }
      if (c.Execute.id === "connections.create" && args) {
        list = [
          ...list,
          conn({
            id: `created-${String(args.nickname)}`,
            nickname: String(args.nickname),
            host: String(args.host),
            username: String(args.username ?? ""),
          }),
        ];
      }
      if (c.Execute.id === "connections.rename" && args) {
        const id = String(args.id);
        list = list.map((entry) =>
          entry.id === id ? { ...entry, nickname: String(args.name) } : entry,
        );
      }
    }
    return null;
  });
  return {
    controller: createConnectionsController({ query, dispatch }),
    commands,
  };
}

const mounted: Array<() => void> = [];

/**
 * jsdom 29's `HTMLDialogElement` ships only the `open` attribute — no
 * `showModal`/`close`. The overlay drives the native API (Playwright owns the
 * real webview path), so these rendered tests install the minimal native-shaped
 * shim only when it is missing.
 */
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

function mount(controller: ConnectionsController, pane?: "left" | "right") {
  const host = document.createElement("div");
  document.body.append(host);
  mounted.push(
    render(
      () => ConnectionsOverlay({ controller, pane, resumeOnMount: !!pane, onClose: () => undefined }),
      host,
    ),
  );
  return host;
}

/**
 * Let the controller's dispatched promises and the overlay's effects settle.
 * The post-render focus task runs on a timer when rAF is unavailable (as in
 * jsdom), so the assertions below await the condition itself rather than
 * assuming a fixed number of turns.
 */
async function settle() {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
}

/** Poll until the focus claim lands; deterministic under full-suite load. */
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

describe("saved locations in the invoking pane", () => {
  it("keeps arrow focus and selection on the same record across refresh and inner Escape", async () => {
    const h = harness([COLD, WARM]);
    const host = mount(h.controller, "right");
    const focusId = () => document.activeElement?.getAttribute("data-record-id");
    await waitFor(() => focusId() === COLD.id, "first saved location");
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    await waitFor(() => focusId() === WARM.id, "second saved location");
    await h.controller.refresh();
    await settle();
    expect(host.querySelector(".net-detail h2")?.textContent).toBe(WARM.nickname);
    await click("connections-delete-warm");
    host.querySelector("dialog")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(host.querySelector("dialog")!.open).toBe(true);
    expect(h.controller.snapshot().pendingForgetId).toBeNull();
    expect(h.commands).toEqual([]);
  });

  it("keeps the record picked while the opening refresh is still running", async () => {
    let release = () => {};
    let hold: Promise<void> | null = null;
    const controller = createConnectionsController({
      query: async () => {
        await hold;
        return { Connections: [COLD, WARM] };
      },
      dispatch: async () => null,
    });
    await controller.refresh();
    hold = new Promise((resolve) => { release = resolve; });
    const host = mount(controller, "left");
    await settle();
    await click("connections-row-warm");
    expect(host.querySelector(".net-detail h2")?.textContent).toBe(WARM.nickname);

    release();
    await settle();
    await settle();
    expect(host.querySelector(".net-detail h2")?.textContent).toBe(WARM.nickname);
    expect(host.querySelector('[data-testid="connections-delete-warm"]')).not.toBeNull();
  });

  it("changes startup for the selected SMB share without converting it to SFTP", async () => {
    const share = conn({ id: "archive", kind: "smb", nickname: "Archive", share: "Files" });
    const h = harness([share]);
    mount(h.controller, "left");
    await waitFor(() => document.activeElement?.getAttribute("data-record-id") === share.id, "saved share");
    await click("connections-auto-reconnect");
    expect(h.commands).toEqual([{ Execute: {
      id: "connections.update",
      args: { id: share.id, nickname: share.nickname, host: share.host, kind: "smb", share: "Files", auto_reconnect: true },
    } }]);
  });
});

describe("connections overlay list/detail", () => {
  it("loads the selected record's detail and keeps DOM focus on its stable id", async () => {
    const h = harness([COLD, WARM]);
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-row-warm");
    expect(h.controller.snapshot().editingId).toBe("c-warm");
    expect(
      document.querySelector('[data-testid="connections-detail"]')!.textContent,
    ).toContain("warm");
    // The detail form is bound to the selected record, not the first row.
    expect(
      document.querySelector<HTMLInputElement>('[data-testid="connections-host"]')!
        .value,
    ).toBe("warm.example");

    // A fresh query rebuilds the rows; focus stays on the same stable id.
    await h.controller.renameRecord("c-warm", "warm-renamed");
    await waitFor(
      () => document.activeElement?.getAttribute("data-record-id") === "c-warm",
      "focus to follow the renamed record",
    );
    expect(
      document.querySelector('[data-testid="connections-row-warm-renamed"]'),
    ).not.toBeNull();
    expect(document.querySelector('[data-testid="connections-row-warm"]')).toBeNull();
  });

  it("Save changes on a new record lands the detail and focus on its stable id", async () => {
    const h = harness([COLD]);
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    const set = (testid: string, value: string) => {
      const input = document.querySelector<HTMLInputElement>(
        `[data-testid="${testid}"]`,
      )!;
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
    };
    set("connections-nickname", "lab");
    set("connections-host", "nas.local");
    set("connections-username", "alice");
    await click("connections-save");

    expect(h.commands).toEqual([
      {
        Execute: {
          id: "connections.create",
          args: {
            nickname: "lab",
            host: "nas.local",
            port: 22,
            username: "alice",
            remote_root: "/",
            auto_reconnect: false,
            kind: "sftp",
          },
        },
      },
    ]);
    await waitFor(
      () => document.activeElement?.getAttribute("data-record-id") === "created-lab",
      "focus to land on the created record",
    );
    expect(
      document.querySelector('[data-testid="connections-row-lab"]'),
    ).not.toBeNull();
  });

  it("a dirty edit asks before another record replaces it on screen", async () => {
    const h = harness([COLD, WARM]);
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-row-cold");
    const nickname = document.querySelector<HTMLInputElement>(
      '[data-testid="connections-nickname"]',
    )!;
    nickname.value = "cold-edited";
    nickname.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(
      document.querySelector('[data-testid="connections-dirty-indicator"]'),
    ).not.toBeNull();

    await click("connections-row-warm");
    expect(
      document.querySelector('[data-testid="connections-discard-confirm"]'),
    ).not.toBeNull();
    // Still editing the dirty record — the detail has not switched yet.
    expect(h.controller.snapshot().editingId).toBe("c-cold");

    await click("connections-discard-continue");
    expect(
      document.querySelector('[data-testid="connections-discard-confirm"]'),
    ).toBeNull();
    expect(h.controller.snapshot().editingId).toBe("c-cold");
    expect(
      document.querySelector<HTMLInputElement>(
        '[data-testid="connections-nickname"]',
      )!.value,
    ).toBe("cold-edited");

    await click("connections-row-warm");
    await click("connections-discard-confirm-btn");
    expect(h.controller.snapshot().editingId).toBe("c-warm");
    expect(
      document.querySelector<HTMLInputElement>(
        '[data-testid="connections-nickname"]',
      )!.value,
    ).toBe("warm");
  });

  it("Forget asks first, then removes only the addressed record", async () => {
    const h = harness([COLD, WARM]);
    mount(h.controller);
    await h.controller.refresh();
    await settle();

    await click("connections-delete-cold");
    expect(
      document.querySelector('[data-testid="connections-delete-confirm"]'),
    ).not.toBeNull();
    expect(h.commands).toHaveLength(0);

    await click("connections-delete-cancel");
    expect(
      document.querySelector('[data-testid="connections-delete-confirm"]'),
    ).toBeNull();
    expect(h.commands).toHaveLength(0);

    await click("connections-delete-cold");
    await click("connections-delete-confirm-btn");
    expect(h.commands).toEqual([
      { Execute: { id: "connections.forget", args: { id: "c-cold" } } },
    ]);
    expect(document.querySelector('[data-testid="connections-row-cold"]')).toBeNull();
    expect(document.querySelector('[data-testid="connections-row-warm"]')).not.toBeNull();
  });
});
