/**
 * Connection manager controller — list/save/delete/connect routing, TOFU
 * and mismatch prompts keyed off typed ApiErrorKind (never message text).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

import { CoreError } from "../api";
import type {
  ApiError,
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import {
  canAcceptHostKey,
  createConnectionsController,
  defaultConnectionForm,
  formFromConnection,
  hostKeyPromptFromError,
  isHostKeyMismatch,
  isHostKeyUntrusted,
  sftpLocationId,
  startupConnectLabel,
  startupFailureMap,
  type ConnectionsController,
} from "./connections";

function conn(partial: Partial<ConnectionInfo> & Pick<ConnectionInfo, "nickname">): ConnectionInfo {
  return {
    id: partial.id ?? `c-fixture-${partial.nickname}`,
    nickname: partial.nickname,
    kind: partial.kind ?? "sftp",
    host: partial.host ?? "127.0.0.1",
    port: partial.port ?? 22,
    username: partial.username ?? "quickthorn",
    remote_root: partial.remote_root ?? "/",
    auto_reconnect: partial.auto_reconnect ?? false,
    availability: partial.availability ?? "Unknown",
    location_id:
      partial.location_id ??
      sftpLocationId(
        partial.username ?? "quickthorn",
        partial.host ?? "127.0.0.1",
        partial.port ?? 22,
        partial.remote_root ?? "/",
      ),
    connected: partial.connected ?? false,
    credential_present: partial.credential_present ?? false,
    ...(partial.auth ? { auth: partial.auth } : {}),
    ...(partial.key_file ? { key_file: partial.key_file } : {}),
  };
}

function apiError(kind: ApiError["kind"], reason = "test"): CoreError {
  return new CoreError({
    kind,
    reason,
    target: null,
    action: null,
  });
}

function harness(initial: ConnectionInfo[] = []) {
  let list = [...initial];
  const queries: Query[] = [];
  const commands: Command[] = [];
  let connectImpl: ((c: Command) => Promise<QueryResult | null>) | null = null;

  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (q === "Connections") {
      return { Connections: [...list] };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });

  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    if (connectImpl) {
      return connectImpl(c);
    }
    if (typeof c !== "object" || c === null || !("Execute" in c)) return null;
    const { id, args } = c.Execute;
    if (id === "connections.save" && args) {
      const nickname = String(args.nickname);
      const next = conn({
        nickname,
        host: String(args.host ?? "127.0.0.1"),
        port: Number(args.port ?? 22),
        username: String(args.username ?? "quickthorn"),
        remote_root: (args.remote_root as string | null | undefined) ?? "/",
        auto_reconnect: Boolean(args.auto_reconnect),
        kind: "sftp",
        credential_present: false,
        connected: false,
      });
      const idx = list.findIndex((e) => e.nickname === nickname);
      if (idx >= 0) list[idx] = { ...list[idx]!, ...next, credential_present: list[idx]!.credential_present, connected: list[idx]!.connected };
      else list.push(next);
    }
    // Task 5.5 replaced the nickname-addressed upsert with explicit
    // create/update-by-id; adopt the record shape the real store returns.
    if (id === "connections.create" && args) {
      const nickname = String(args.nickname);
      list.push(
        conn({
          id: `c-created-${nickname}`,
          nickname,
          host: String(args.host ?? "127.0.0.1"),
          port: Number(args.port ?? 22),
          username: String(args.username ?? "quickthorn"),
          remote_root: (args.remote_root as string | null | undefined) ?? "/",
          auto_reconnect: Boolean(args.auto_reconnect),
          kind: args.kind === "smb" ? "smb" : "sftp",
        }),
      );
    }
    if (id === "connections.update" && args) {
      const target = String(args.id);
      list = list.map((e) =>
        e.id === target
          ? {
              ...e,
              nickname: (args.nickname as string | undefined) ?? e.nickname,
              host: (args.host as string | undefined) ?? e.host,
              port: (args.port as number | undefined) ?? e.port,
              username: (args.username as string | undefined) ?? e.username,
              remote_root:
                args.remote_root === undefined
                  ? e.remote_root
                  : (args.remote_root as string | null),
              auto_reconnect:
                (args.auto_reconnect as boolean | undefined) ?? e.auto_reconnect,
            }
          : e,
      );
    }
    if (id === "connections.rename" && args) {
      const target = String(args.id);
      list = list.map((e) =>
        e.id === target ? { ...e, nickname: String(args.name) } : e,
      );
    }
    if (id === "connections.forget" && args) {
      list = list.filter((e) => e.id !== String(args.id));
    }
    if (id === "connections.delete" && args) {
      list = list.filter((e) => e.nickname !== String(args.nickname));
    }
    if (id === "connections.connect" && args) {
      const nick = String(args.nickname);
      list = list.map((e) =>
        e.nickname === nick ? { ...e, connected: true } : e,
      );
    }
    if (id === "locations.connect" && args) {
      const host = String(args.host);
      const port = Number(args.port);
      const username = String(args.username);
      list = list.map((e) =>
        e.host === host && e.port === port && e.username === username
          ? { ...e, connected: true, credential_present: Boolean(args.store_password) || e.credential_present }
          : e,
      );
    }
    if (id === "locations.disconnect" && args) {
      const idStr = String(args.id);
      list = list.map((e) => {
        const loc = sftpLocationId(
          e.username,
          e.host,
          e.port,
          e.remote_root ?? "/",
        );
        return loc === idStr ? { ...e, connected: false } : e;
      });
    }
    return null;
  });

  const controller = createConnectionsController({ query, dispatch });
  return {
    controller,
    query,
    dispatch,
    queries,
    commands,
    setList: (next: ConnectionInfo[]) => {
      list = [...next];
    },
    setConnectImpl: (fn: typeof connectImpl) => {
      connectImpl = fn;
    },
  };
}

describe("defaultConnectionForm / formFromConnection", () => {
  it("defaults have no password field and sftp kind", () => {
    const form = defaultConnectionForm();
    expect(form.kind).toBe("sftp");
    expect(form.port).toBe(22);
    expect(form).not.toHaveProperty("password");
    expect(Object.keys(form).sort()).toEqual(
      [
        "auto_reconnect",
        "host",
        "kind",
        "nickname",
        "port",
        "remote_root",
        "username",
      ].sort(),
    );
  });

  it("formFromConnection copies non-secret fields only", () => {
    const c = conn({
      nickname: "lab",
      host: "nas.local",
      port: 2222,
      username: "alice",
      remote_root: "/srv",
      auto_reconnect: true,
      credential_present: true,
    });
    const form = formFromConnection(c);
    expect(form).toEqual({
      nickname: "lab",
      host: "nas.local",
      port: 2222,
      username: "alice",
      remote_root: "/srv",
      auto_reconnect: true,
      kind: "sftp",
    });
    expect(form).not.toHaveProperty("password");
    expect(form).not.toHaveProperty("credential_present");
  });
});

describe("host-key typed error helpers", () => {
  it("recognises HostKeyUntrusted structurally, not by message text", () => {
    const err = apiError(
      {
        HostKeyUntrusted: {
          host: "fixture.example",
          port: 2222,
          algorithm: "ssh-ed25519",
          fingerprint: "SHA256:fixture-untrusted",
        },
      },
      "totally unrelated prose",
    );
    expect(isHostKeyUntrusted(err)).toEqual({
      host: "fixture.example",
      port: 2222,
      algorithm: "ssh-ed25519",
      fingerprint: "SHA256:fixture-untrusted",
    });
    expect(isHostKeyMismatch(err)).toBeNull();
    expect(hostKeyPromptFromError(err)).toEqual({
      kind: "untrusted",
      host: "fixture.example",
      port: 2222,
      algorithm: "ssh-ed25519",
      fingerprint: "SHA256:fixture-untrusted",
    });
  });

  it("recognises HostKeyMismatch structurally", () => {
    const err = apiError(
      {
        HostKeyMismatch: {
          host: "tampered.example",
          port: 22,
          algorithm: "rsa-sha2-512",
          fingerprint: "SHA256:fixture-changed",
        },
      },
      "key looks fine actually",
    );
    expect(isHostKeyMismatch(err)).toEqual({
      host: "tampered.example",
      port: 22,
      algorithm: "rsa-sha2-512",
      fingerprint: "SHA256:fixture-changed",
    });
    expect(isHostKeyUntrusted(err)).toBeNull();
    expect(hostKeyPromptFromError(err)).toEqual({
      kind: "mismatch",
      host: "tampered.example",
      port: 22,
      algorithm: "rsa-sha2-512",
      fingerprint: "SHA256:fixture-changed",
    });
  });

  it("does not treat generic Vfs as host-key even if reason mentions host key", () => {
    const err = apiError("Vfs", "HostKeyUntrusted HostKeyMismatch accept-new");
    expect(isHostKeyUntrusted(err)).toBeNull();
    expect(isHostKeyMismatch(err)).toBeNull();
    expect(hostKeyPromptFromError(err)).toBeNull();
  });

  it("mismatch is never acceptable; untrusted is", () => {
    const key = {
      host: "h",
      port: 22,
      algorithm: "ssh-ed25519",
      fingerprint: "SHA256:fixture",
    };
    expect(canAcceptHostKey({ kind: "mismatch", ...key })).toBe(false);
    expect(canAcceptHostKey({ kind: "untrusted", ...key })).toBe(true);
  });
});

describe("createConnectionsController", () => {
  let h: ReturnType<typeof harness>;
  let c: ConnectionsController;

  beforeEach(() => {
    h = harness([
      conn({
        nickname: "cold",
        host: "cold.example",
        port: 22,
        username: "u",
        credential_present: false,
      }),
      conn({
        nickname: "warm",
        host: "warm.example",
        port: 2222,
        username: "w",
        credential_present: true,
        connected: false,
      }),
    ]);
    c = h.controller;
  });

  it("refresh loads Query::Connections into snapshot", async () => {
    await c.refresh();
    const snap = c.snapshot();
    // The restore report rides alongside (task 5.2): per-record startup
    // reasons refresh whenever the list does.
    expect(h.queries).toEqual(["Connections", "RestoreSnapshot"]);
    expect(snap.connections.map((e) => e.nickname)).toEqual(["cold", "warm"]);
    expect(snap.connections[0]!.credential_present).toBe(false);
    expect(snap.connections[1]!.credential_present).toBe(true);
    expect(snap.error).toBeNull();
    expect(snap.loading).toBe(false);
  });

  it("malformed-store error surfaces as load failure, not empty list", async () => {
    h.query.mockRejectedValueOnce(
      apiError("ConnectionsSyntax", "invalid toml at line 3"),
    );
    // Leave a stale list so a silent-empty bug would clear it incorrectly
    // without reporting the reason.
    h.setList([conn({ nickname: "stale" })]);
    await c.refresh();
    // First refresh populates, then force error path:
    h.query.mockRejectedValueOnce(
      apiError("ConnectionsSyntax", "invalid toml at line 3"),
    );
    await c.refresh();
    const snap = c.snapshot();
    expect(snap.error).toMatch(/invalid toml/i);
    expect(snap.connections).toEqual([]);
    // Discriminating: reason must be present — empty list alone is not enough.
    expect(snap.error).not.toBeNull();
  });

  it("save dispatches connections.create without password then refreshes", async () => {
    c.setForm({
      nickname: "lab",
      host: "nas.local",
      port: 22,
      username: "alice",
      remote_root: "/",
      auto_reconnect: false,
      kind: "sftp",
    });
    await c.save();
    const createCmd = h.commands.find(
      (cmd) => typeof cmd === "object" && cmd !== null && "Execute" in cmd && cmd.Execute.id === "connections.create",
    );
    expect(createCmd).toEqual({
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
    });
    expect(JSON.stringify(createCmd)).not.toMatch(/password/i);
    expect(c.snapshot().connections.some((e) => e.nickname === "lab")).toBe(
      true,
    );
  });

  it("forget addresses the stable record id rather than the nickname", async () => {
    await c.refresh();
    c.requestForget("c-fixture-cold");
    await c.confirmForget();
    expect(h.commands).toEqual(expect.arrayContaining([{
      Execute: { id: "connections.forget", args: { id: "c-fixture-cold" } },
    }]));
    expect(c.snapshot().connections.map((e) => e.nickname)).toEqual(["warm"]);
  });

  it("keychain connect dispatches connections.connect with no password", async () => {
    await c.refresh();
    await c.connect("warm");
    expect(h.commands).toEqual(expect.arrayContaining([{
      Execute: {
        id: "connections.connect",
        args: {
          nickname: "warm",
          accept_new_host_key: false,
        },
      },
    }]));
    const connectCmd = h.commands.find(
      (cmd) => typeof cmd === "object" && cmd !== null && "Execute" in cmd && cmd.Execute.id === "connections.connect",
    );
    expect(JSON.stringify(connectCmd)).not.toMatch(/password/i);
    expect(c.snapshot().passwordPrompt).toBeNull();
    expect(
      c.snapshot().connections.find((e) => e.nickname === "warm")?.connected,
    ).toBe(true);
  });

  it("a key record connects by nickname and asks for a passphrase only when core needs one", async () => {
    h = harness([
      conn({
        nickname: "keyed",
        host: "keyed.example",
        port: 22,
        username: "u",
        credential_present: false,
        auth: "key",
        key_file: "/keys/id_ed25519",
      }),
    ]);
    c = h.controller;
    await c.refresh();

    // No stored secret is not a reason to ask: an unencrypted key needs none.
    let encrypted = true;
    h.setConnectImpl(async (cmd) => {
      const id =
        typeof cmd === "object" && cmd !== null && "Execute" in cmd
          ? cmd.Execute.id
          : "";
      if (id === "connections.connect" && encrypted) {
        throw apiError("CredentialMissing");
      }
      return null;
    });
    await c.connect("keyed");
    expect(h.commands.at(-1)).toMatchObject({
      Execute: { id: "connections.connect", args: { nickname: "keyed" } },
    });
    expect(c.snapshot().passwordPrompt).toMatchObject({
      nickname: "keyed",
      key_file: "/keys/id_ed25519",
    });
    expect(c.snapshot().error).toBeNull();

    // The passphrase rides the direct connect together with the key.
    encrypted = false;
    await c.submitPassword("unlock", false);
    expect(h.commands).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          Execute: expect.objectContaining({
            id: "locations.connect",
            args: expect.objectContaining({
              auth: "key",
              key_file: "/keys/id_ed25519",
              password: "unlock",
              store_password: false,
            }),
          }),
        }),
      ]),
    );
  });

  it("first-time connect opens password prompt; submit uses locations.connect + store_password", async () => {
    await c.refresh();
    await c.connect("cold");
    expect(c.snapshot().passwordPrompt).toEqual({
      nickname: "cold",
      host: "cold.example",
      port: 22,
      username: "u",
      remote_root: "/",
    });
    // No connect command yet — waiting for password.
    expect(
      h.commands.some(
        (cmd) =>
          typeof cmd === "object" && cmd !== null && "Execute" in cmd &&
          (cmd.Execute.id === "connections.connect" ||
            cmd.Execute.id === "locations.connect"),
      ),
    ).toBe(false);

    await c.submitPassword("secret-once", true);
    const loc = h.commands.find(
      (cmd) => typeof cmd === "object" && cmd !== null && "Execute" in cmd && cmd.Execute.id === "locations.connect",
    );
    expect(loc).toMatchObject({
      Execute: {
        id: "locations.connect",
        args: {
          host: "cold.example",
          port: 22,
          username: "u",
          password: "secret-once",
          remote_root: "/",
          store_password: true,
          accept_new_host_key: false,
        },
      },
    });
    expect(h.commands.at(-1)).toEqual({
      Execute: {
        id: "connections.connect",
        args: {
          nickname: "cold",
          accept_new_host_key: false,
        },
      },
    });
    expect(c.snapshot().passwordPrompt).toBeNull();
    const cold = c.snapshot().connections.find((e) => e.nickname === "cold");
    expect(cold?.connected).toBe(true);
    expect(cold?.credential_present).toBe(true);
  });

  it("TOFU HostKeyUntrusted opens prompt; accept re-dispatches with accept_new_host_key", async () => {
    await c.refresh();
    let attempts = 0;
    h.setConnectImpl(async (cmd) => {
      if (typeof cmd !== "object" || cmd === null || !("Execute" in cmd) || cmd.Execute.id !== "connections.connect") {
        return null;
      }
      attempts += 1;
      const args = cmd.Execute.args ?? {};
      if (!args.accept_new_host_key) {
        throw apiError(
          {
            HostKeyUntrusted: {
              host: "warm.example",
              port: 2222,
              algorithm: "ssh-ed25519",
              fingerprint: "SHA256:fixture-warm",
            },
          },
          "unknown host key",
        );
      }
      h.setList(
        h.controller.snapshot().connections.map((e) =>
          e.nickname === "warm" ? { ...e, connected: true } : e,
        ),
      );
      // After accept, list is updated on next refresh — mutate via setList before refresh.
      return null;
    });
    // Override dispatch path: first connect throws; accept retries.
    // Re-wire: the harness connectImpl replaces default. Also need refresh to see connected.
    const lists = [
      [
        conn({ nickname: "cold", host: "cold.example", username: "u" }),
        conn({
          nickname: "warm",
          host: "warm.example",
          port: 2222,
          username: "w",
          credential_present: true,
        }),
      ],
      [
        conn({ nickname: "cold", host: "cold.example", username: "u" }),
        conn({
          nickname: "warm",
          host: "warm.example",
          port: 2222,
          username: "w",
          credential_present: true,
          connected: true,
        }),
      ],
    ];
    let listIdx = 0;
    h.query.mockImplementation(async (q: Query) => {
      if (q === "Connections") {
        return { Connections: [...lists[Math.min(listIdx, lists.length - 1)]!] };
      }
      throw new Error("bad query");
    });

    await c.connect("warm");
    expect(c.snapshot().hostKeyPrompt).toEqual({
      kind: "untrusted",
      host: "warm.example",
      port: 2222,
      algorithm: "ssh-ed25519",
      fingerprint: "SHA256:fixture-warm",
    });
    expect(canAcceptHostKey(c.snapshot().hostKeyPrompt!)).toBe(true);

    listIdx = 1;
    await c.acceptHostKey();
    const retries = h.commands.filter(
      (cmd) => typeof cmd === "object" && cmd !== null && "Execute" in cmd && cmd.Execute.id === "connections.connect",
    );
    expect(retries.length).toBeGreaterThanOrEqual(2);
    expect(retries.at(-1)).toEqual({
      Execute: {
        id: "connections.connect",
        args: {
          nickname: "warm",
          accept_new_host_key: true,
        },
      },
    });
    expect(c.snapshot().hostKeyPrompt).toBeNull();
    expect(
      c.snapshot().connections.find((e) => e.nickname === "warm")?.connected,
    ).toBe(true);
    expect(attempts).toBe(2);
  });

  it("HostKeyMismatch opens refusal with no accept affordance", async () => {
    await c.refresh();
    h.setConnectImpl(async (cmd) => {
      if (typeof cmd !== "object" || cmd === null || !("Execute" in cmd) || cmd.Execute.id !== "connections.connect") {
        return null;
      }
      throw apiError(
        {
          HostKeyMismatch: {
            host: "warm.example",
            port: 2222,
            algorithm: "ssh-ed25519",
            fingerprint: "SHA256:fixture-changed",
          },
        },
        "REMOTE HOST IDENTIFICATION HAS CHANGED",
      );
    });
    await c.connect("warm");
    const prompt = c.snapshot().hostKeyPrompt;
    expect(prompt).toEqual({
      kind: "mismatch",
      host: "warm.example",
      port: 2222,
      algorithm: "ssh-ed25519",
      fingerprint: "SHA256:fixture-changed",
    });
    expect(canAcceptHostKey(prompt!)).toBe(false);
    await expect(c.acceptHostKey()).rejects.toThrow(/mismatch|cannot accept|refus/i);
    // Still mismatch — accept must not clear or re-dispatch.
    expect(c.snapshot().hostKeyPrompt?.kind).toBe("mismatch");
    const connectCmds = h.commands.filter(
      (cmd) => typeof cmd === "object" && cmd !== null && "Execute" in cmd && cmd.Execute.id === "connections.connect",
    );
    expect(connectCmds).toHaveLength(1);
  });

  it("disconnect dispatches locations.disconnect with sftp location id", async () => {
    h.setList([
      conn({
        nickname: "warm",
        host: "warm.example",
        port: 2222,
        username: "w",
        remote_root: "/srv",
        credential_present: true,
        connected: true,
      }),
    ]);
    await c.refresh();
    await c.disconnect("warm");
    expect(h.commands).toEqual(expect.arrayContaining([{
      Execute: {
        id: "locations.disconnect",
        args: {
          id: sftpLocationId("w", "warm.example", 2222, "/srv"),
        },
      },
    }]));
  });

  it("disconnect uses the query location_id so SMB does not invent an SFTP id", async () => {
    const locationId = "loc:/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage";
    h.setList([
      conn({
        nickname: "Storage",
        kind: "smb",
        host: "atheneum.local.",
        share: "storage",
        username: "",
        port: 0,
        connected: true,
        location_id: locationId,
      }),
    ]);
    await c.refresh();
    await c.disconnect("Storage");
    expect(h.commands).toEqual(expect.arrayContaining([{
      Execute: {
        id: "locations.disconnect",
        args: { id: locationId },
      },
    }]));
    expect(h.commands).not.toEqual(expect.arrayContaining([{
      Execute: {
        id: "locations.disconnect",
        args: { id: sftpLocationId("", "atheneum.local.", 0, "/") },
      },
    }]));
  });
});

describe("sftpLocationId", () => {
  it("matches core loc:sftp:user@host:port/root shape", () => {
    expect(sftpLocationId("quickthorn", "127.0.0.1", 22, "/")).toBe(
      "loc:sftp:quickthorn@127.0.0.1:22/",
    );
    expect(sftpLocationId("quickthorn", "127.0.0.1", 2222, "/srv")).toBe(
      "loc:sftp:quickthorn@127.0.0.1:2222/srv",
    );
  });
});

describe("Connect to server one-time authentication", () => {
  const endpoint = { ...defaultConnectionForm(), host: "files.example", username: "alice", remote_root: "/work", nickname: "alice@files.example" };
  it("uses keychain directly without saving or rebuilding a location id", async () => {
    const dispatch = vi.fn(async () => null);
    const controller = createConnectionsController({ query: async () => ({ Connections: [] }), dispatch });
    await controller.connectEndpoint(endpoint, "right");
    expect(dispatch.mock.calls).toEqual([[{ Execute: { id: "locations.connect", args: {
      host: endpoint.host, port: endpoint.port, username: endpoint.username,
      remote_root: endpoint.remote_root, password: "", store_password: false,
      pane: "right", accept_new_host_key: false,
    } } }]]);
    expect(controller.snapshot().connectSucceeded).toBe(true);
  });
  it("retains the invoking pane and independent password choice through first-seen-key retry", async () => {
    const dispatch = vi.fn().mockRejectedValueOnce(apiError("CredentialMissing"))
      .mockRejectedValueOnce(apiError({ HostKeyUntrusted: { host: endpoint.host, port: endpoint.port, algorithm: "ssh-ed25519", fingerprint: "SHA256:fixture-endpoint" } }))
      .mockResolvedValue(null);
    const controller = createConnectionsController({ query: async () => ({ Connections: [] }), dispatch });
    await controller.connectEndpoint(endpoint, "right");
    expect(controller.snapshot().passwordPrompt?.host).toBe(endpoint.host);
    await controller.submitPassword("one-shot", false);
    expect(controller.snapshot().connectSucceeded).toBe(false);
    await controller.acceptHostKey();
    expect(dispatch.mock.calls.map(([c]) => c.Execute.id)).toEqual(Array(3).fill("locations.connect"));
    expect(dispatch.mock.calls[2]![0].Execute.args).toMatchObject({ pane: "right", password: "one-shot", store_password: false, accept_new_host_key: true });
    expect(controller.snapshot().connectSucceeded).toBe(true);
    expect(controller.snapshot().passwordPrompt).toBeNull();
  });
});

describe("startup reconnect failures (task 5.2)", () => {
  it("maps the restore report's per-record reasons by nickname", () => {
    const map = startupFailureMap({
      generation: 2,
      connected: ["warm"],
      reconnect_failures: [
        { nickname: "cold", reason: "no saved credential" },
        { nickname: "dead", reason: "host unreachable" },
      ],
      tab_failures: [],
      pending: 0,
    });
    expect(map).toEqual({ cold: "no saved credential", dead: "host unreachable" });
    expect(startupFailureMap(null)).toEqual({});
  });

  it("keeps the report verbatim — no rewriting, no field syntax", () => {
    const map = startupFailureMap({
      generation: 2,
      connected: [],
      reconnect_failures: [{ nickname: "cold", reason: "no saved credential" }],
      tab_failures: [],
      pending: 0,
    });
    expect(map.cold).toBe("no saved credential");
  });

  it("labels the row action Sign in only for a credential-less SFTP failure", () => {
    const entry = conn({ nickname: "cold", credential_present: false });
    expect(startupConnectLabel(entry, "no saved credential")).toBe("Sign in");
    expect(startupConnectLabel(conn({ nickname: "warm", credential_present: true }), "host unreachable")).toBe("Retry");
    expect(startupConnectLabel(conn({ nickname: "nas", kind: "smb", share: "Team", credential_present: false }), "mount failed")).toBe("Retry");
    expect(startupConnectLabel(entry, null)).toBe("Connect");
  });

  it("refresh keeps the list usable when the restore read fails", async () => {
    const query = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Connections") return { Connections: [conn({ nickname: "cold" })] };
      throw new Error("restore unavailable");
    });
    const controller = createConnectionsController({ query, dispatch: async () => null });
    await controller.refresh();
    expect(controller.snapshot().connections).toHaveLength(1);
    expect(controller.snapshot().error).toBeNull();
    expect(controller.snapshot().startupFailures).toEqual({});
  });

  it("refresh folds settled startup failures into the snapshot", async () => {
    const query = vi.fn(async (q: Query): Promise<QueryResult> => {
      if (q === "Connections") return { Connections: [conn({ nickname: "cold" })] };
      if (q === "RestoreSnapshot") {
        return {
          RestoreSnapshot: {
            generation: 2,
            connected: [],
            reconnect_failures: [{ nickname: "cold", reason: "no saved credential" }],
            tab_failures: [],
            pending: 0,
          },
        };
      }
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    });
    const controller = createConnectionsController({ query, dispatch: async () => null });
    await controller.refresh();
    expect(controller.snapshot().startupFailures).toEqual({ cold: "no saved credential" });
  });
});
