/**
 * RG-3 — saved Edit through the one shared editor is addressed by stable record
 * id: Save dispatches `connections.update { id, … }` (never the legacy nickname
 * upsert `connections.save`), for both protocols, and a rename collision is the
 * store's typed error rather than a silent overwrite.
 */
import { describe, expect, it, vi } from "vitest";

import type { NetworkLocationDraft } from "./addNetworkLocation";
import { createAddNetworkLocationDialogController } from "./addNetworkLocation";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

const sftpEdit: NetworkLocationDraft = {
  type: "sftp",
  intent: "edit",
  savedId: "c-archive",
  savedNickname: "Archive",
  nickname: "Archive",
  host: "archive.example",
  port: 2222,
  username: "alice",
  remote_root: "/srv/data",
  auto_reconnect: true,
};

const smbEdit: NetworkLocationDraft = {
  type: "smb",
  intent: "edit",
  savedId: "c-team",
  savedNickname: "Team shortcut",
  nickname: "Team shortcut",
  host: "atheneum.local",
  share: "Team",
  auto_reconnect: true,
};

function harness(initial: NetworkLocationDraft) {
  const executeCommand = vi.fn(async () => null);
  const connectEndpoint = vi.fn(async () => undefined);
  const connections = {
    clearForm: vi.fn(),
    setForm: vi.fn(),
    save: vi.fn(async () => undefined),
    connectEndpoint,
  };
  const controller = createAddNetworkLocationDialogController(initial, {
    connections,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
    executeCommand,
  });
  return { connections, controller, executeCommand, connectEndpoint };
}

function executedCalls(executeCommand: ReturnType<typeof vi.fn>) {
  return executeCommand.mock.calls.map(([id, args]) => [id, args] as const);
}

describe("RG-3 an edit draft saves by stable id", () => {
  it("keeps an edited name on the same saved record when its address also changes", async () => {
    for (const draft of [sftpEdit, smbEdit]) {
      const h = harness(draft);
      if (draft.type === "smb") h.controller.setSmb({ nickname: "Shared archive" });
      else h.controller.setSftp({ nickname: "Shared archive" });
      if (draft.type === "smb") h.controller.setAddress("smb://nas.local/Other");
      else h.controller.setAddress("files.local");
      await h.controller.saveOnly();
      expect(h.executeCommand).toHaveBeenCalledWith("connections.update", expect.objectContaining({
        id: draft.savedId, nickname: "Shared archive",
      }));
      expect(h.connectEndpoint).not.toHaveBeenCalled();
    }
  });

  it("updates the SFTP record by id and never dispatches connections.save", async () => {
    const h = harness(sftpEdit);
    expect(h.controller.snapshot().saveLocation).toBe(true);

    await h.controller.saveOnly();

    expect(executedCalls(h.executeCommand)).toEqual([
      [
        "connections.update",
        {
          id: "c-archive",
          kind: "sftp",
          host: "archive.example",
          port: 2222,
          username: "alice",
          remote_root: "/srv/data",
          nickname: "Archive",
          auto_reconnect: true,
        },
      ],
    ]);
    expect(
      executedCalls(h.executeCommand).some(([id]) => id === "connections.save"),
    ).toBe(false);
    expect(h.controller.snapshot().announcement).toBe("Saved. Not connected.");
  });

  it("updates the SMB record by id after a share replacement", async () => {
    const h = harness(smbEdit);
    h.controller.setAddress("smb://atheneum.local/Other");

    await h.controller.saveOnly();

    expect(executedCalls(h.executeCommand)).toEqual([
      [
        "connections.update",
        {
          id: "c-team",
          kind: "smb",
          host: "atheneum.local",
          share: "Other",
          nickname: "Team shortcut",
          auto_reconnect: true,
        },
      ],
    ]);
    expect(
      executedCalls(h.executeCommand).some(([id]) => id === "connections.save"),
    ).toBe(false);
  });

  it("updates by id before connecting when Save this location is kept on an edit", async () => {
    const h = harness(sftpEdit);

    await h.controller.connectOpen();

    expect(executedCalls(h.executeCommand)).toEqual([
      [
        "connections.update",
        expect.objectContaining({ id: "c-archive", kind: "sftp" }),
      ],
    ]);
    expect(h.connectEndpoint).toHaveBeenCalledWith(
      expect.objectContaining({ host: "archive.example", kind: "sftp" }),
      undefined,
    );
    expect(h.connections.save).not.toHaveBeenCalled();
  });

  it("surfaces a rename collision instead of silently overwriting another record", async () => {
    const h = harness(sftpEdit);
    h.executeCommand.mockRejectedValueOnce(
      new Error("nickname already taken: warm"),
    );
    h.controller.setSftp({ nickname: "warm" });

    await h.controller.saveOnly();

    expect(h.controller.snapshot().error).toMatch(/already taken/i);
    expect(h.controller.snapshot().announcement).not.toBe("Saved. Not connected.");
  });
});

it("can switch a saved WebDAV connection from bearer token back to basic authentication", async () => {
  const h = harness({ ...sftpEdit, type: "webdav", unencrypted: false, bearer: true });
  h.controller.setSftp({ bearer: false });
  await h.controller.saveOnly();
  expect(executedCalls(h.executeCommand)).toEqual([
    ["connections.update", expect.objectContaining({ id: "c-archive", kind: "webdav", bearer: false, unencrypted: false })],
  ]);
});
