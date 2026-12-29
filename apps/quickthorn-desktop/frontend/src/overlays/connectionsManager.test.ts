/**
 * Saved-connection manager (task 5.5) — list/detail editing over stable record
 * ids: explicit Save changes/Cancel, dirty-edit protection, rename that keeps
 * the id and endpoint, and a confirmed record-ID-addressed Forget that touches
 * nothing but the store. Every mutation refreshes from a fresh query, and the
 * keyboard focus id survives row churn.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CoreError } from "../api";
import type {
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import {
  createConnectionsController,
  formFromConnection,
  type ConnectionsController,
} from "./connections";

function conn(
  partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">,
): ConnectionInfo {
  const username = partial.username ?? "quickthorn";
  const host = partial.host ?? "127.0.0.1";
  const port = partial.port ?? 22;
  const root = partial.remote_root ?? "/";
  return {
    id: partial.id ?? `id-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host,
    port,
    username,
    remote_root: root,
    share: partial.share,
    auto_reconnect: partial.auto_reconnect ?? false,
    availability: partial.availability ?? "Unknown",
    location_id:
      partial.location_id ?? `loc:sftp:${username}@${host}:${port}${root}`,
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
  };
}

function apiError(reason: string): CoreError {
  return new CoreError({ kind: "ConnectionsIo", reason, target: null, action: null });
}

/**
 * Store stub that answers `Query::Connections` from a mutable list and applies
 * the stable-ID commands the way the real store does. It keeps no endpoint or
 * credential side tables on purpose: if the controller tried to delete files,
 * mounts or keychain entries there is nowhere for it to do so, and the
 * dispatch log proves it issued the one addressed command only.
 */
function harness(initial: ConnectionInfo[] = []) {
  let list = [...initial];
  const queries: Query[] = [];
  const commands: Command[] = [];
  let queryImpl: ((q: Query) => Promise<QueryResult>) | null = null;

  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (queryImpl) return queryImpl(q);
    if (q === "Connections") return { Connections: [...list] };
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });

  const replace = (next: ConnectionInfo) => {
    const index = list.findIndex((entry) => entry.id === next.id);
    if (index >= 0) list[index] = next;
    else list.push(next);
  };

  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    if (typeof c !== "object" || c === null || !("Execute" in c)) return null;
    const { id, args } = c.Execute;
    if (id === "connections.create" && args) {
      replace(
        conn({
          id: `created-${String(args.nickname)}`,
          nickname: String(args.nickname),
          host: String(args.host),
          port: Number(args.port ?? 22),
          username: String(args.username ?? ""),
          remote_root: (args.remote_root as string | null | undefined) ?? "/",
          auto_reconnect: Boolean(args.auto_reconnect),
          kind: args.kind === "smb" ? "smb" : "sftp",
          share: args.share == null ? undefined : String(args.share),
        }),
      );
    }
    if (id === "connections.update" && args) {
      const target = list.find((entry) => entry.id === String(args.id));
      if (target == null) throw apiError(`no record ${String(args.id)}`);
      replace({
        ...target,
        nickname: (args.nickname as string | undefined) ?? target.nickname,
        host: (args.host as string | undefined) ?? target.host,
        port: (args.port as number | undefined) ?? target.port,
        username: (args.username as string | undefined) ?? target.username,
        remote_root:
          args.remote_root === undefined
            ? target.remote_root
            : (args.remote_root as string | null),
        share:
          args.share === undefined
            ? target.share
            : ((args.share as string | null) ?? undefined),
        auto_reconnect:
          (args.auto_reconnect as boolean | undefined) ?? target.auto_reconnect,
      });
    }
    if (id === "connections.rename" && args) {
      const target = list.find((entry) => entry.id === String(args.id));
      if (target == null) throw apiError(`no record ${String(args.id)}`);
      replace({ ...target, nickname: String(args.name) });
    }
    if (id === "connections.forget" && args) {
      list = list.filter((entry) => entry.id !== String(args.id));
    }
    if (id === "connections.connect" && args) {
      const nick = String(args.nickname);
      list = list.map((entry) =>
        entry.nickname === nick ? { ...entry, connected: true } : entry,
      );
    }
    if (id === "locations.disconnect" && args) {
      const loc = String(args.id);
      list = list.map((entry) =>
        entry.location_id === loc ? { ...entry, connected: false } : entry,
      );
    }
    return null;
  });

  return {
    controller: createConnectionsController({ query, dispatch }),
    query,
    dispatch,
    queries,
    commands,
    setQueryImpl: (impl: typeof queryImpl) => {
      queryImpl = impl;
    },
    snapshotList: () => structuredClone(list),
    findById: (id: string) => list.find((entry) => entry.id === id),
    commandIds: () =>
      commands
        .filter(
          (cmd): cmd is Extract<Command, { Execute: unknown }> =>
            typeof cmd === "object" && cmd !== null && "Execute" in cmd,
        )
        .map((cmd) => cmd.Execute.id),
  };
}

const COLDS = conn({
  id: "c-cold",
  nickname: "cold",
  host: "cold.example",
  username: "u",
  credential_present: false,
  location_id: "loc:sftp:u@cold.example:22/",
});
const WARMS = conn({
  id: "c-warm",
  nickname: "warm",
  host: "warm.example",
  port: 2222,
  username: "w",
  credential_present: true,
  location_id: "loc:sftp:w@warm.example:2222/",
});

describe("connections manager list/detail over stable ids", () => {
  let h: ReturnType<typeof harness>;
  let c: ConnectionsController;

  beforeEach(() => {
    h = harness([COLDS, WARMS]);
    c = h.controller;
  });

  it("selecting a record loads its detail from the stable id", async () => {
    await c.refresh();
    await c.selectConnection("c-warm");
    const snap = c.snapshot();
    expect(snap.selectedId).toBe("c-warm");
    expect(snap.editingId).toBe("c-warm");
    expect(snap.editingNickname).toBe("warm");
    expect(snap.form).toEqual(formFromConnection(WARMS));
    expect(snap.dirty).toBe(false);
    // A stale nickname must not address a record: ids are the identity.
    expect(h.findById("c-warm")?.id).toBe("c-warm");
  });

  it("editing the nickname field marks the detail dirty", async () => {
    await c.refresh();
    await c.selectConnection("c-warm");
    c.setForm({ nickname: "warm-renamed" });
    const snap = c.snapshot();
    expect(snap.dirty).toBe(true);
    expect(c.hasUnsavedChanges()).toBe(true);
    // Dirty is a comparison against the stored record, not a write latch: a
    // value typed and then undone is clean again.
    c.setForm({ nickname: "warm" });
    expect(c.snapshot().dirty).toBe(false);
    expect(c.hasUnsavedChanges()).toBe(false);
  });

  it("Cancel reverts the detail to the stored record and clears dirty", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    c.setForm({ nickname: "typo", host: "elsewhere.example", port: 2200 });
    expect(c.snapshot().dirty).toBe(true);
    c.cancelEdit();
    const snap = c.snapshot();
    expect(snap.form).toEqual(formFromConnection(COLDS));
    expect(snap.dirty).toBe(false);
    expect(snap.editingId).toBe("c-cold");
    expect(h.commandIds()).not.toContain("connections.update");
    expect(h.commandIds()).not.toContain("connections.save");
  });

  it("dirty switch prompts before changing the editor record", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    c.setForm({ nickname: "cold-typo" });
    await c.selectConnection("c-warm");
    let snap = c.snapshot();
    expect(snap.discard).toEqual({ kind: "select", id: "c-warm" });
    // The editor still owns the dirty record — nothing switched yet.
    expect(snap.editingId).toBe("c-cold");
    expect(snap.form.nickname).toBe("cold-typo");
    expect(snap.selectedId).toBe("c-cold");

    c.continueEditing();
    snap = c.snapshot();
    expect(snap.discard).toBeNull();
    expect(snap.editingId).toBe("c-cold");
    expect(snap.form.nickname).toBe("cold-typo");
    expect(snap.dirty).toBe(true);

    await c.selectConnection("c-warm");
    expect(c.snapshot().discard).toEqual({ kind: "select", id: "c-warm" });
    expect(await c.confirmDiscard()).toBe(false);
    snap = c.snapshot();
    expect(snap.discard).toBeNull();
    expect(snap.editingId).toBe("c-warm");
    expect(snap.form).toEqual(formFromConnection(WARMS));
    expect(snap.dirty).toBe(false);
  });

  it("closing with unsaved edits asks discard vs continue editing", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    c.setForm({ host: "changed.example" });
    expect(c.requestClose()).toBe(false);
    expect(c.snapshot().discard).toEqual({ kind: "close" });
    c.continueEditing();
    expect(c.snapshot().discard).toBeNull();
    expect(c.snapshot().open).toBe(true);
    expect(c.snapshot().form.host).toBe("changed.example");

    expect(c.requestClose()).toBe(false);
    expect(await c.confirmDiscard()).toBe(true);
    expect(c.snapshot().discard).toBeNull();
    expect(c.snapshot().open).toBe(false);

    // A clean detail closes without a prompt.
    await c.refresh();
    await c.selectConnection("c-warm");
    expect(c.requestClose()).toBe(true);
    expect(c.snapshot().discard).toBeNull();
  });

  it("Add opens a fresh create detail and Save changes creates then refreshes", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    c.setForm({ nickname: "dirty-typo" });
    c.newConnection();
    expect(c.snapshot().editingId).toBeNull();
    expect(c.snapshot().discard).toBeNull();
    expect(c.snapshot().dirty).toBe(false);

    c.setForm({
      nickname: "lab",
      host: "nas.local",
      port: 2222,
      username: "alice",
      remote_root: "/srv",
      auto_reconnect: true,
    });
    expect(c.snapshot().dirty).toBe(true);
    await c.save();
    const create = h.commands.find(
      (cmd) =>
        typeof cmd === "object" &&
        cmd !== null &&
        "Execute" in cmd &&
        cmd.Execute.id === "connections.create",
    );
    expect(create).toEqual({
      Execute: {
        id: "connections.create",
        args: {
          nickname: "lab",
          host: "nas.local",
          port: 2222,
          username: "alice",
          remote_root: "/srv",
          auto_reconnect: true,
          kind: "sftp",
        },
      },
    });
    expect(JSON.stringify(create)).not.toMatch(/password/i);
    // Fresh query after the mutation: the refreshed list carries the record.
    expect(h.queries.at(-1)).toBe("Connections");
    expect(h.snapshotList().some((entry) => entry.nickname === "lab")).toBe(true);
    expect(c.snapshot().dirty).toBe(false);
    expect(c.snapshot().editingId).toBe("created-lab");
    expect(c.snapshot().selectedId).toBe("created-lab");
  });

  it("lands on the id the create path minted even when the store normalizes the name", async () => {
    await c.refresh();
    c.newConnection();
    c.setForm({
      nickname: "lab",
      host: "nas.local",
      port: 22,
      username: "alice",
    });
    // The store's answer is authoritative: an aliased/normalized nickname must
    // not send the read-back looking for a record it will never find.
    h.setQueryImpl(async (q) => {
      if (q === "Connections") {
        return {
          Connections: [
            conn({
              id: "c-normalized",
              nickname: "lab (2)",
              host: "nas.local",
              username: "alice",
            }),
          ],
        };
      }
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });

    await c.save();

    const snap = c.snapshot();
    expect(snap.editingId).toBe("c-normalized");
    expect(snap.selectedId).toBe("c-normalized");
    expect(snap.editingNickname).toBe("lab (2)");
    expect(snap.dirty).toBe(false);
  });

  it("Save changes on an existing detail updates by id and preserves the id", async () => {
    await c.refresh();
    await c.selectConnection("c-warm");
    c.setForm({ host: "warm2.example", port: 2200, auto_reconnect: true });
    await c.save();
    const update = h.commands.find(
      (cmd) =>
        typeof cmd === "object" &&
        cmd !== null &&
        "Execute" in cmd &&
        cmd.Execute.id === "connections.update",
    );
    expect(update).toEqual({
      Execute: {
        id: "connections.update",
        args: {
          id: "c-warm",
          nickname: "warm",
          host: "warm2.example",
          port: 2200,
          username: "w",
          remote_root: "/",
          auto_reconnect: true,
        },
      },
    });
    expect(h.commandIds()).not.toContain("connections.save");
    expect(h.queries.at(-1)).toBe("Connections");
    const stored = h.findById("c-warm");
    expect(stored?.id).toBe("c-warm");
    expect(stored?.host).toBe("warm2.example");
    expect(stored?.credential_present).toBe(true);
    // Detail follows the record it just saved instead of snapping to create.
    expect(c.snapshot().editingId).toBe("c-warm");
    expect(c.snapshot().dirty).toBe(false);
  });

  it("rename addresses the stable id and keeps the endpoint", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    await c.renameRecord("c-cold", "cold-renamed");
    expect(h.commands).toEqual(
      expect.arrayContaining([
        {
          Execute: {
            id: "connections.rename",
            args: { id: "c-cold", name: "cold-renamed" },
          },
        },
      ]),
    );
    expect(h.queries.at(-1)).toBe("Connections");
    const stored = h.findById("c-cold");
    expect(stored?.id).toBe("c-cold");
    expect(stored?.nickname).toBe("cold-renamed");
    expect(stored?.host).toBe("cold.example");
    expect(stored?.username).toBe("u");
    expect(c.snapshot().editingId).toBe("c-cold");
    expect(c.snapshot().form.nickname).toBe("cold-renamed");
    expect(c.snapshot().selectedId).toBe("c-cold");
  });

  it("a rename collision surfaces as the typed error and overwrites nothing", async () => {
    await c.refresh();
    await c.selectConnection("c-cold");
    h.dispatch.mockRejectedValueOnce(
      apiError("nickname already taken: warm"),
    );
    await expect(c.renameRecord("c-cold", "warm")).rejects.toThrow(
      /already taken/i,
    );
    expect(h.findById("c-cold")?.nickname).toBe("cold");
    expect(h.findById("c-warm")?.nickname).toBe("warm");
    expect(c.snapshot().error).toMatch(/already taken/i);
    expect(c.snapshot().editingId).toBe("c-cold");
  });
});

describe("connections manager Forget", () => {
  let h: ReturnType<typeof harness>;
  let c: ConnectionsController;

  beforeEach(() => {
    h = harness([
      conn({
        id: "c-media",
        nickname: "Multimedia",
        kind: "smb",
        host: "atheneum",
        share: "multimedia",
        username: "",
        port: 0,
        credential_present: true,
        connected: true,
        location_id: "loc:/mnt/atheneum/multimedia",
      }),
      WARMS,
    ]);
    c = h.controller;
  });

  it("Forget requires confirmation before it dispatches the addressed delete", async () => {
    await c.refresh();
    c.requestForget("c-media");
    expect(c.snapshot().pendingForgetId).toBe("c-media");
    expect(h.commandIds()).not.toContain("connections.forget");
    expect(h.commandIds()).not.toContain("connections.delete");

    c.cancelForget();
    expect(c.snapshot().pendingForgetId).toBeNull();
    expect(h.commandIds()).not.toContain("connections.forget");

    c.requestForget("c-media");
    await c.confirmForget();
    expect(h.commands).toEqual(
      expect.arrayContaining([
        { Execute: { id: "connections.forget", args: { id: "c-media" } } },
      ]),
    );
    expect(c.snapshot().pendingForgetId).toBeNull();
    expect(h.queries.at(-1)).toBe("Connections");
    expect(h.snapshotList().map((entry) => entry.id)).toEqual(["c-warm"]);
  });

  it("confirmed Forget leaves files, mount and credentials intact", async () => {
    await c.refresh();
    const filesBefore = h.snapshotList();
    c.requestForget("c-media");
    await c.confirmForget();

    // Exactly one command was issued, and it is the record-addressed one: no
    // disconnect, no unmount, no keychain write or delete.
    expect(h.commandIds()).toEqual(["connections.forget"]);
    expect(JSON.stringify(h.commands)).not.toMatch(/disconnect|credential|keychain|password/i);

    // The store's non-record half is untouched: the only removed entry is the
    // forgotten record, and the endpoint facts it pointed at are unchanged.
    const filesAfter = h.snapshotList();
    expect(filesAfter.map((entry) => entry.id)).toEqual(
      filesBefore.map((entry) => entry.id).filter((id) => id !== "c-media"),
    );
    const survivor = filesAfter.find((entry) => entry.id === "c-warm");
    const before = filesBefore.find((entry) => entry.id === "c-warm");
    expect(survivor).toEqual(before);
    // The refreshed query is the record of truth, not a local edit.
    expect(h.queries.at(-1)).toBe("Connections");
    expect(h.snapshotList().some((entry) => entry.id === "c-media")).toBe(false);
  });

  it("keyboard focus stays on the stable record id across a refresh and falls to a neighbour", async () => {
    // Ids are deliberately not nickname order, so a position-based focus pick
    // would choose a different record than the retained stable id.
    h = harness([
      conn({ id: "c-zulu", nickname: "alpha", host: "alpha.example" }),
      conn({ id: "c-alpha", nickname: "zulu", host: "zulu.example" }),
    ]);
    c = h.controller;
    await c.refresh();
    await c.selectConnection("c-alpha");
    expect(c.snapshot().focusId).toBe("c-alpha");

    await c.refresh();
    expect(c.snapshot().focusId).toBe("c-alpha");

    c.requestForget("c-alpha");
    await c.confirmForget();
    expect(c.snapshot().focusId).toBe("c-zulu");
    expect(c.snapshot().selectedId).toBeNull();
    expect(c.snapshot().editingId).toBeNull();
  });
});

describe("connections manager malformed store", () => {
  it("a malformed store surfaces the reason instead of an empty list", async () => {
    const h = harness([COLDS]);
    h.setQueryImpl(async (q) => {
      if (q === "Connections") throw apiError("invalid toml at line 3");
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });
    await h.controller.refresh();
    const snap = h.controller.snapshot();
    expect(snap.error).toMatch(/invalid toml/i);
    expect(snap.connections).toEqual([]);
  });

  it("a failed detail load keeps the edited record instead of blanking it", async () => {
    let fail = false;
    const h = harness([COLDS]);
    h.setQueryImpl(async (q) => {
      if (q === "Connections") {
        if (fail) throw apiError("invalid toml at line 3");
        return { Connections: [COLDS] };
      }
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });
    await h.controller.refresh();
    await h.controller.selectConnection("c-cold");
    h.controller.setForm({ nickname: "edited" });
    fail = true;
    await h.controller.save();
    expect(h.controller.snapshot().error).toMatch(/invalid toml/i);
    expect(h.controller.snapshot().editingId).toBe("c-cold");
    expect(h.controller.snapshot().form.nickname).toBe("edited");
  });
});
