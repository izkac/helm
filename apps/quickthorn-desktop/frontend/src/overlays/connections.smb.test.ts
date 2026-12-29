/**
 * SMB connection-manager list/connect: share on the row, no Quickthorn credential
 * badge, Connect dispatches connections.connect with no password prompt.
 */
import { describe, expect, it, vi } from "vitest";

import type {
  Command,
  ConnectionInfo,
  Query,
  QueryResult,
} from "../generated/api";
import {
  connectionRowSubtitle,
  createConnectionsController,
  showsCredentialBadge,
  sftpLocationId,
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
    share: partial.share,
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
  };
}

function harness(initial: ConnectionInfo[] = []) {
  let list = [...initial];
  const commands: Command[] = [];

  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (q === "Connections") {
      return { Connections: [...list] };
    }
    throw new Error(`unexpected query ${JSON.stringify(q)}`);
  });

  const dispatch = vi.fn(async (c: Command): Promise<QueryResult | null> => {
    commands.push(c);
    if (typeof c !== "object" || c === null || !("Execute" in c)) return null;
    const { id, args } = c.Execute;
    if (id === "connections.connect" && args) {
      const nick = String(args.nickname);
      list = list.map((e) =>
        e.nickname === nick ? { ...e, connected: true } : e,
      );
    }
    return null;
  });

  return {
    controller: createConnectionsController({ query, dispatch }),
    commands,
  };
}

describe("SMB connection manager row and connect", () => {
  const host = "atheneum";
  const share = "multimedia";
  const smb = conn({
    nickname: "media",
    kind: "smb",
    host,
    share,
    username: "should-not-appear",
    port: 22,
    remote_root: "/should-not-appear",
    credential_present: false,
    connected: false,
    location_id: `loc:/mnt/${host}/${share}`,
  });
  const sftpCold = conn({
    nickname: "cold",
    host: "cold.example",
    username: "u",
    credential_present: false,
  });

  it("lists nickname, smb kind, host, and share without a credential badge", () => {
    const subtitle = connectionRowSubtitle(smb);
    expect(subtitle).toContain(smb.kind);
    expect(subtitle).toContain(host);
    expect(subtitle).toContain(share);
    expect(subtitle).not.toContain(`${smb.username}@${host}:${smb.port}`);
    expect(subtitle).not.toContain(smb.remote_root ?? "");
    expect(showsCredentialBadge(smb)).toBe(false);
    expect(
      showsCredentialBadge({ ...smb, credential_present: true }),
    ).toBe(false);
    expect(showsCredentialBadge(sftpCold)).toBe(false);
    expect(
      showsCredentialBadge({ ...sftpCold, credential_present: true }),
    ).toBe(true);
  });

  it("Connect dispatches connections.connect with no password prompt", async () => {
    const h = harness([smb, sftpCold]);
    await h.controller.refresh();

    await h.controller.connect("media");
    const snap = h.controller.snapshot();
    expect(snap.passwordPrompt).toBeNull();
    const connectCmd = h.commands.find(
      (cmd) =>
        typeof cmd === "object" &&
        cmd !== null &&
        "Execute" in cmd &&
        cmd.Execute.id === "connections.connect",
    );
    expect(connectCmd).toEqual({
      Execute: {
        id: "connections.connect",
        args: {
          nickname: "media",
          accept_new_host_key: false,
        },
      },
    });
    expect(JSON.stringify(connectCmd)).not.toMatch(/password/i);
    expect(snap.connections.find((e) => e.nickname === "media")?.connected).toBe(
      true,
    );

    await h.controller.connect("cold");
    expect(h.controller.snapshot().passwordPrompt).toEqual({
      nickname: "cold",
      host: "cold.example",
      port: 22,
      username: "u",
      remote_root: "/",
    });
    expect(
      h.commands.filter(
        (cmd) =>
          typeof cmd === "object" &&
          cmd !== null &&
          "Execute" in cmd &&
          cmd.Execute.id === "connections.connect",
      ),
    ).toHaveLength(1);
  });
});
