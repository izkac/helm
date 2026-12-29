import { CoreError } from "../api";
import { createConnectionsController } from "./connections";
import { describe, expect, it, vi } from "vitest";

import type { Query, QueryResult, SmbMountAssistance } from "../generated/api";
import {
  createAddNetworkLocationDialogController,
  type NetworkLocationDraft,
} from "./addNetworkLocation";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

function missingLocationMessage(host: string, share: string): string {
  return `SMB share \`${share}\` on \`${host}\` did not appear as a network Location`;
}

describe("add network location SMB Open controller", () => {
  const host = "nas.local";
  const share = "Team Files";
  const pane = "right" as const;
  const plan: SmbMountAssistance = {
    command: `gio mount 'smb://${host}/Team%20Files'`,
    os: "linux",
    url: `smb://${host}/Team%20Files`,
  };

  function harness(initial: NetworkLocationDraft = { host: "", share: "", type: "smb" }) {
    const query = vi.fn<(request: Query) => Promise<QueryResult>>();
    const writeClipboard = vi.fn<(text: string) => Promise<void>>(
      async () => undefined,
    );
    const executeCommand = vi.fn<
      (id: string, args?: Record<string, unknown>) => Promise<unknown>
    >(async () => null);
    const connections = {
      clearForm: vi.fn(),
      setForm: vi.fn(),
      save: vi.fn(async () => undefined),
    };
    const onMutation = vi.fn();
    const onOpened = vi.fn();
    const controller = createAddNetworkLocationDialogController(initial, {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (hostName) =>
        createSmbMountAssistanceController(hostName, query),
      executeCommand,
      onMutation,
      onOpened,
      pane,
      writeClipboard,
    });
    return {
      connections,
      controller,
      executeCommand,
      onMutation,
      onOpened,
      query,
      writeClipboard,
    };
  }

  async function settlePlan(test: ReturnType<typeof harness>) {
    await vi.waitFor(() => {
      expect(test.controller.snapshot().plan).toEqual(plan);
    });
  }

  it("auto-queries the plan once host and share are valid, without Preview", async () => {
    const test = harness();
    test.query.mockResolvedValue({ SmbMountAssistance: plan });

    test.controller.setSmb({ host });
    expect(test.query).not.toHaveBeenCalled();

    test.controller.setSmb({ share });
    expect(test.query).toHaveBeenCalledWith({
      SmbMountAssistance: { host, share },
    });
    await settlePlan(test);
    expect(test.executeCommand).not.toHaveBeenCalled();
  });

  it("opens without a Preview click, passes the pane, and does not claim the file manager opened", async () => {
    const test = harness();
    test.query.mockResolvedValue({ SmbMountAssistance: plan });
    test.controller.setSmb({ host, share });

    await test.controller.openSmb();

    expect(test.executeCommand).toHaveBeenCalledTimes(1);
    expect(test.executeCommand).toHaveBeenCalledWith("locations.open_smb_assist", {
      host,
      share,
      pane,
    });
    expect(test.connections.save).not.toHaveBeenCalled();
    expect(test.controller.snapshot().announcement).not.toBe(
      "System file manager opened.",
    );
    expect(test.controller.snapshot().announcement).toBe("");
    expect(test.controller.snapshot().error).toBeNull();
    expect(test.onOpened).toHaveBeenCalledTimes(1);
  });

  it("saves kind=smb only when Save this location is explicitly checked", async () => {
    const nickname = "media";
    const test = harness();
    test.query.mockResolvedValue({ SmbMountAssistance: plan });

    test.controller.setSmb({ host, share });
    await test.controller.openSmb();
    expect(test.executeCommand.mock.calls).toEqual([
      ["locations.open_smb_assist", { host, share, pane }],
    ]);

    test.executeCommand.mockClear();
    test.onMutation.mockClear();
    test.onOpened.mockClear();
    test.controller.setSmb({
      auto_reconnect: true,
      nickname,
    });
    test.controller.setSaveLocation(true);
    await test.controller.openSmb();

    expect(test.connections.save).not.toHaveBeenCalled();
    expect(test.connections.setForm).not.toHaveBeenCalled();
    expect(test.executeCommand.mock.calls).toEqual([
      [
        "connections.save",
        {
          auto_reconnect: true,
          host,
          kind: "smb",
          nickname,
          share,
        },
      ],
      ["locations.open_smb_assist", { host, share, pane }],
    ]);
    expect(JSON.stringify(test.executeCommand.mock.calls)).not.toMatch(/password/i);
    expect(test.onMutation).toHaveBeenCalledWith("connections.save");
    expect(test.onOpened).toHaveBeenCalledTimes(1);
  });

  it("keeps the dialog open and shows opener or missing-Location errors instead of a success line", async () => {
    const openerReason = "Error mounting location: volume doesn't exist";
    const missing = missingLocationMessage(host, share);
    const test = harness();
    test.query.mockResolvedValue({ SmbMountAssistance: plan });
    test.controller.setSmb({ host, share });

    test.executeCommand.mockRejectedValueOnce(new Error(openerReason));
    await test.controller.openSmb();
    expect(test.controller.snapshot()).toMatchObject({
      announcement: "",
      error: openerReason,
    });
    expect(test.onOpened).not.toHaveBeenCalled();

    test.executeCommand.mockRejectedValueOnce(new Error(missing));
    await test.controller.openSmb();
    expect(test.controller.snapshot()).toMatchObject({
      announcement: "",
      error: missing,
    });
    expect(test.onOpened).not.toHaveBeenCalled();
  });

  it("does not open when a named save is refused", async () => {
    const test = harness();
    test.query.mockResolvedValue({ SmbMountAssistance: plan });
    test.controller.setSmb({
      auto_reconnect: false,
      host,
      nickname: "media",
      share,
    });
    test.controller.setSaveLocation(true);
    test.executeCommand.mockRejectedValueOnce(new Error("save refused"));

    await test.controller.openSmb();

    expect(test.executeCommand).toHaveBeenCalledTimes(1);
    expect(test.executeCommand).toHaveBeenCalledWith(
      "connections.save",
      expect.objectContaining({ kind: "smb", nickname: "media" }),
    );
    expect(test.controller.snapshot().error).toBe("save refused");
    expect(test.onOpened).not.toHaveBeenCalled();
  });
  it("Save only stores a generated non-secret name without connecting or closing", async () => {
    const test = harness({ type: "smb", host, share, intent: "save" });
    expect(test.controller.snapshot().saveLocation).toBe(true);
    await test.controller.saveOnly();
    expect(test.executeCommand.mock.calls).toEqual([["connections.save", { kind: "smb", host, share, nickname: `${host}/${share}`, auto_reconnect: false }]]);
    expect(test.onOpened).not.toHaveBeenCalled();
    expect(test.controller.snapshot().announcement).toBe("Saved. Not connected.");
  });
  it("does not infer saving from nickname and clears startup when saving is unchecked", async () => {
    const test = harness({ type: "smb", host, share, nickname: "old-name", auto_reconnect: true });
    expect(test.controller.snapshot().saveLocation).toBe(false);
    await test.controller.openSmb();
    expect(test.executeCommand.mock.calls).toEqual([["locations.open_smb_assist", { host, share, pane }]]);
    test.controller.setSaveLocation(true);
    test.controller.setSmb({ auto_reconnect: true });
    test.controller.setSaveLocation(false);
    expect(test.controller.snapshot().draft.auto_reconnect).toBe(false);
  });

});

describe("Connect dialog runtime ownership", () => {
  const draft = { type: "sftp" as const, host: "files.example", port: 22, username: "alice", nickname: "", remote_root: "/work", auto_reconnect: false };
  function harness() {
    const dispatch = vi.fn().mockResolvedValue(null);
    const connections = createConnectionsController({ query: async () => ({ Connections: [] }), dispatch });
    const onOpened = vi.fn();
    const controller = createAddNetworkLocationDialogController(draft, {
      connections, createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(), onOpened, pane: "right",
    });
    return { controller, dispatch, onOpened };
  }
  it("opens SFTP from the unsaved draft and closes only after command success", async () => {
    const test = harness();
    await test.controller.connectOpen();
    expect(test.dispatch.mock.calls.map(([c]) => c.Execute.id)).toEqual(["locations.connect"]);
    expect(test.dispatch.mock.calls[0]![0].Execute.args).toMatchObject({ host: draft.host, username: draft.username, pane: "right", store_password: false });
    expect(test.onOpened).toHaveBeenCalledOnce();
  });
  it("keeps draft and dialog through password and mismatch refusal", async () => {
    const test = harness();
    test.dispatch.mockRejectedValueOnce(new CoreError({ kind: "CredentialMissing", reason: "Password required", action: null, target: null }))
      .mockRejectedValueOnce(new CoreError({ kind: { HostKeyMismatch: { host: draft.host, port: draft.port, algorithm: "ssh-ed25519", fingerprint: "SHA256:fixture-changed" } }, reason: "Changed key", action: null, target: null }));
    await test.controller.connectOpen();
    expect(test.controller.snapshot().passwordPrompt).not.toBeNull();
    await test.controller.submitPassword("one-shot", false);
    await test.controller.acceptHostKey();
    expect(test.dispatch).toHaveBeenCalledTimes(2);
    expect(test.controller.snapshot().draft).toEqual(draft);
    expect(test.controller.snapshot().error).toContain("mismatch cannot be accepted");
    expect(test.onOpened).not.toHaveBeenCalled();
  });
});

describe("Connect dialog SMB share browser", () => {
  it("retains known shares after browse failure and ignores results after switching server", async () => {
    const known = { host: "nas", address: "smb://nas", label: "nas", shares: [{ host: "nas", share: "Team", address: "smb://nas/Team", mounts: [], saved_nicknames: [] }], truncated: false };
    let resolve!: () => void;
    const executeCommand = vi.fn().mockRejectedValueOnce(new Error("Authentication needed. Enter a share manually and connect."))
      .mockImplementationOnce(() => new Promise<void>((r) => { resolve = r; }));
    const readShares = vi.fn(async () => ({ browse_supported: true, servers: [known], truncated: false }));
    const controller = createAddNetworkLocationDialogController({ type: "smb", host: "nas", share: "" }, {
      connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() },
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand, readShares,
    });
    await controller.refreshShares();
    await controller.browseShares();
    expect(controller.snapshot().server?.shares).toEqual(known.shares);
    expect(controller.snapshot().browseError).toContain("Authentication needed");
    const pending = controller.browseShares();
    await vi.waitFor(() => expect(resolve).toBeDefined());
    controller.setSmb({ host: "other" });
    resolve();
    await pending;
    expect(controller.snapshot().server).toBeNull();
    expect(executeCommand.mock.calls[1]![1].request_id).toBeGreaterThan(executeCommand.mock.calls[0]![1].request_id);
    expect(controller.snapshot().draft.host).toBe("other");
  });
});

it("edits the exact saved record by id and hydrates startup without creating a second row", async () => {
  const saved = { id: "c-fixture-team", nickname: "Team shortcut", kind: "smb" as const, host: "nas", share: "Team", auto_reconnect: true, username: "", port: 22, remote_root: "/", location_id: "loc:mounted-team", connected: false, credential_present: false, availability: "Unknown" as const };
  const dispatch = vi.fn(async () => null);
  const executeCommand = vi.fn(
    async (_id: string, _args?: Record<string, unknown>) => null,
  );
  const connections = createConnectionsController({ query: async () => ({ Connections: [saved] }), dispatch });
  const controller = createAddNetworkLocationDialogController({ type: "smb", intent: "edit", savedId: saved.id, savedNickname: saved.nickname, nickname: saved.nickname, host: saved.host, share: saved.share }, {
    connections, executeCommand, createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  await controller.loadSaved();
  expect(controller.snapshot().draft.auto_reconnect).toBe(saved.auto_reconnect);
  controller.setSmb({ nickname: "other record" });
  const replacementShare = "Other";
  controller.setAddress(`smb://${saved.host}/${replacementShare}`);
  expect(controller.snapshot().draft.nickname).toBe("other record");
  expect(controller.snapshot().draft.auto_reconnect).toBe(saved.auto_reconnect);
  await controller.saveOnly();
  expect(executeCommand.mock.calls).toEqual([["connections.update", { id: saved.id, kind: "smb", host: saved.host, share: replacementShare, nickname: "other record", auto_reconnect: saved.auto_reconnect }]]);
  expect(executeCommand.mock.calls.map(([id]) => id)).not.toContain("connections.save");
});

it("never connects the previous endpoint after an invalid password-bearing address", async () => {
  const executeCommand = vi.fn(async () => null);
  const onOpened = vi.fn();
  const controller = createAddNetworkLocationDialogController({ type: "smb", host: "nas", share: "Team" }, {
    connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() }, executeCommand, onOpened,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  controller.setAddress("sftp://alice:secret@elsewhere");
  await controller.connectOpen();
  expect(executeCommand).not.toHaveBeenCalled();
  expect(onOpened).not.toHaveBeenCalled();
  expect(controller.snapshot().error).toContain("Passwords are not accepted");
  expect(controller.snapshot().address).not.toContain("secret");
});

it("does not close or refresh a dismissed SMB dialog when OS connect later succeeds", async () => {
  let resolve!: () => void;
  const onOpened = vi.fn();
  const controller = createAddNetworkLocationDialogController({ type: "smb", host: "nas", share: "Team" }, {
    connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() },
    executeCommand: () => new Promise<void>((r) => { resolve = r; }), onOpened,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  const pending = controller.connectOpen();
  controller.dispose();
  resolve();
  await pending;
  expect(onOpened).not.toHaveBeenCalled();
});


it("preserves a new SMB name and startup choice through replacement addresses and protocol switches", async () => {
  const executeCommand = vi.fn(async () => null);
  const controller = createAddNetworkLocationDialogController({ type: "smb", host: "nas", share: "Team" }, {
    connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() }, executeCommand,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  const nickname = "My team";
  controller.setSaveLocation(true);
  controller.setSmb({ nickname, auto_reconnect: true });
  controller.setAddress("smb://nas/Other");
  expect(controller.snapshot().draft).toMatchObject({ nickname, auto_reconnect: true, share: "Other" });
  controller.switchType("sftp");
  controller.setAddress("smb://archive/Records");
  await controller.saveOnly();
  expect(executeCommand.mock.calls).toEqual([["connections.save", { kind: "smb", host: "archive", share: "Records", nickname, auto_reconnect: true }]]);
});

it("preserves SFTP startup and explicit name when parsing a replacement address", async () => {
  const setForm = vi.fn();
  const controller = createAddNetworkLocationDialogController({ type: "sftp", host: "old", username: "alice", port: 22, remote_root: "/", nickname: "Work", auto_reconnect: true }, {
    connections: { clearForm: vi.fn(), setForm, save: vi.fn() }, executeCommand: vi.fn(),
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  controller.setSaveLocation(true);
  controller.setAddress("sftp://bob@new:2222/work");
  await controller.saveOnly();
  expect(setForm).toHaveBeenCalledWith({ kind: "sftp", host: "new", username: "bob", port: 2222, remote_root: "/work", nickname: "Work", auto_reconnect: true });
});

it.each(["nfs://elsewhere/share", "smb://elsewhere/extra/path", "sftp://alice:secret@elsewhere"])("does not browse the previous host after rejected address %s", async (address) => {
  const executeCommand = vi.fn(async () => null);
  const controller = createAddNetworkLocationDialogController({ type: "smb", host: "nas", share: "Team" }, {
    connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() }, executeCommand,
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  controller.setAddress(address);
  await controller.browseShares();
  expect(executeCommand).not.toHaveBeenCalled();
  expect(controller.snapshot().addressError).toBeTruthy();
});
