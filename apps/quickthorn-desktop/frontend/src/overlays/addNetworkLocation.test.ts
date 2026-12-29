import { connectionAddress } from "./connections";
import { describe, expect, it, vi } from "vitest";

import type { Query, QueryResult, SmbMountAssistance } from "../generated/api";
import {
  createAddNetworkLocationDialogController,
  defaultSftpNetworkLocationDraft,
  deriveSftpNickname,
  parseNetworkLocationAddress,
  saveSftpNetworkLocation,
  switchNetworkLocationType,
  validateNetworkLocationDraft,
  type NetworkLocationDraft,
  type SftpNetworkLocationDraft,
} from "./addNetworkLocation";
import {
  createSmbMountActionGate,
  createSmbMountAssistanceController,
} from "./smbMount";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((accept) => {
    resolve = accept;
  });
  return { promise, resolve };
}

describe("network location address parsing", () => {
  it.each([
    ["ftp", "ftp", 21, true],
    ["ftps", "ftps", 21, false],
    ["ftps-implicit", "ftps", 990, false],
    ["dav", "webdav", 80, true],
    ["davs", "webdav", 443, false],
    ["http", "webdav", 80, true],
    ["https", "webdav", 443, false],
  ])("parses %s with an explicit transport", (scheme, type, port, unencrypted) => {
    expect(parseNetworkLocationAddress(`${scheme}://alice@files.example/Team%20Files`)).toMatchObject({
      ok: true, draft: { type, host: "files.example", username: "alice", port, remote_root: "/Team Files", unencrypted },
    });
    expect(parseNetworkLocationAddress(`${scheme}://alice:secret@files.example/`)).toMatchObject({
      ok: false, carriesCredential: true,
    });
  });

  it("accepts a server-only SMB address for browsing", () => {
    expect(parseNetworkLocationAddress("smb://atheneum")).toEqual({ ok: true, draft: { type: "smb", host: "atheneum", share: "" } });
  });
  it("fills an editable SFTP draft from a complete URL", () => {
    expect(
      parseNetworkLocationAddress(
        "sftp://alice@files.example:2222/srv/Team%20Files",
      ),
    ).toEqual({
      ok: true,
      draft: {
        auto_reconnect: false,
        host: "files.example",
        nickname: "alice@files.example",
        port: 2222,
        remote_root: "/srv/Team Files",
        type: "sftp",
        username: "alice",
      },
    });
  });

  it("uses the secret-free SFTP defaults when URL parts are omitted", () => {
    expect(parseNetworkLocationAddress("sftp://files.example")).toEqual({
      ok: true,
      draft: {
        auto_reconnect: false,
        host: "files.example",
        nickname: "files.example",
        port: 22,
        remote_root: "/",
        type: "sftp",
        username: "",
      },
    });
  });

  it("derives an SFTP nickname only when the visible draft has none", () => {
    const draft: SftpNetworkLocationDraft = {
      auto_reconnect: true,
      host: "files.example",
      nickname: "Work files",
      port: 2200,
      remote_root: "/srv",
      type: "sftp",
      username: "alice",
    };

    expect(deriveSftpNickname(draft)).toBe(draft);
    expect(deriveSftpNickname({ ...draft, nickname: "" })).toEqual({
      ...draft,
      nickname: "alice@files.example",
    });
  });

  it.each([
    ["smb://nas.local/Team%20Files", "nas.local", "Team Files"],
    [String.raw`\\nas.local\Team Files`, "nas.local", "Team Files"],
  ])("fills an editable SMB draft from %s", (address, host, share) => {
    expect(parseNetworkLocationAddress(address)).toEqual({
      ok: true,
      draft: { host, share, type: "smb" },
    });
  });

  it("creates default fields for a protocol without a prior draft", () => {
    const sftp = switchNetworkLocationType(
      { host: "nas.local", share: "Team", type: "smb" },
      "sftp",
    );
    expect(sftp).toEqual({
      auto_reconnect: false,
      host: "",
      nickname: "",
      port: 22,
      remote_root: "/",
      type: "sftp",
      username: "",
    });

    expect(switchNetworkLocationType(sftp, "smb")).toEqual({
      host: "",
      share: "",
      type: "smb",
    });
  });

  it.each([
    ["nfs://files.example/share", "Use SFTP, SMB, FTP, FTPS, WebDAV or a UNC address.", "host"],
    ["sftp:///srv/data", "The address must include a host.", "host"],
    ["smb:///Team", "The address must include a host.", "host"],
    ["sftp://files.example:abc/root", "Enter a port from 1 to 65535", "port"],
    ["sftp://files.example:0/root", "Enter a port from 1 to 65535", "port"],
    ["sftp://files.example:65536/root", "Enter a port from 1 to 65535", "port"],
    ["sftp://alice@files.example/%ZZ", "The address contains invalid percent encoding.", "host"],
    ["smb://nas.local/Team%ZZ", "The address contains invalid percent encoding.", "share"],

    ["smb://nas.local:1445/Team", "SMB addresses cannot include a port.", "host"],
    ["smb://nas.local/Team/Archive", "An SMB address must contain exactly one share name.", "share"],
    [String.raw`\\nas.local\Team\Archive`, "An SMB address must contain exactly one share name.", "share"],
    [String.raw`\\nas.local\Team%2FArchive`, "An SMB address must contain exactly one share name.", "share"],
    [String.raw`\\nas.local\Team%5CArchive`, "An SMB address must contain exactly one share name.", "share"],
  ])("refuses %s on the responsible field", (address, error, field) => {
    expect(parseNetworkLocationAddress(address)).toEqual({
      error,
      field,
      ok: false,
    });
  });

  it("refuses a URL password before it can enter draft state", () => {
    expect(
      parseNetworkLocationAddress("sftp://alice:secret@files.example/root"),
    ).toEqual({
      error: "Passwords are not accepted in network addresses.",
      field: "host",
      carriesCredential: true,
      ok: false,
    });
  });
});

describe("network location action helpers", () => {
  const sftpDraft: SftpNetworkLocationDraft = {
    auto_reconnect: true,
    host: "files.example",
    nickname: "Work files",
    port: 2222,
    remote_root: "/srv/data",
    type: "sftp",
    username: "alice",
  };

  it("validates required visible fields before dispatch", () => {
    expect(
      validateNetworkLocationDraft({ ...sftpDraft, nickname: " " }),
    ).toEqual({ field: "nickname", message: "Enter a nickname." });
    expect(
      validateNetworkLocationDraft({ ...sftpDraft, host: "" }),
    ).toEqual({ field: "host", message: "Enter an SFTP host." });
    expect(
      validateNetworkLocationDraft({ ...sftpDraft, port: 65_536 }),
    ).toEqual({
      field: "port",
      message: "Enter a port from 1 to 65535",
    });
    expect(
      validateNetworkLocationDraft({ ...sftpDraft, username: "" }),
    ).toEqual({ field: "username", message: "Enter an SFTP username." });
    expect(
      validateNetworkLocationDraft({ host: "", share: "Team", type: "smb" }),
    ).toEqual({ field: "host", message: "Enter an SMB host." });
    expect(
      validateNetworkLocationDraft({ host: "nas.local", share: "", type: "smb" }),
    ).toEqual({ field: "share", message: "Enter an SMB share." });
    expect(validateNetworkLocationDraft(sftpDraft)).toBeNull();
  });

  it("clears and fills the existing controller, saves, then reports mutation", async () => {
    const events: string[] = [];
    const controller = {
      clearForm: () => events.push("clear"),
      setForm: (form: object) => events.push(`form:${JSON.stringify(form)}`),
      save: async () => {
        events.push("save");
      },
    };

    await saveSftpNetworkLocation(sftpDraft, controller, () => {
      events.push("mutation");
    });

    expect(events).toEqual([
      "clear",
      `form:${JSON.stringify({
        auto_reconnect: true,
        host: "files.example",
        kind: "sftp",
        nickname: "Work files",
        port: 2222,
        remote_root: "/srv/data",
        username: "alice",
      })}`,
      "save",
      "mutation",
    ]);
  });

  it("reports neither a validation failure nor a rejected save as a mutation", async () => {
    const controller = {
      clearForm: vi.fn(),
      setForm: vi.fn(),
      save: vi.fn(async () => {
        throw new Error("save refused");
      }),
    };
    const onSaved = vi.fn();

    await expect(
      saveSftpNetworkLocation(
        { ...sftpDraft, username: "" },
        controller,
        onSaved,
      ),
    ).rejects.toThrow("Enter an SFTP username.");
    expect(controller.clearForm).not.toHaveBeenCalled();

    await expect(
      saveSftpNetworkLocation(sftpDraft, controller, onSaved),
    ).rejects.toThrow("save refused");
    expect(onSaved).not.toHaveBeenCalled();
  });
});

describe("add network location dialog controller", () => {
  const validSftp: SftpNetworkLocationDraft = {
    auto_reconnect: true,
    host: "files.example",
    nickname: "Work files",
    port: 2222,
    remote_root: "/srv/data",
    type: "sftp",
    username: "alice",
  };

  function harness(
    initial: NetworkLocationDraft = defaultSftpNetworkLocationDraft(),
  ) {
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
    const controller = createAddNetworkLocationDialogController(initial, {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) =>
        createSmbMountAssistanceController(host, query),
      executeCommand,
      onMutation,
      writeClipboard,
    });
    return {
      connections,
      controller,
      executeCommand,
      onMutation,
      query,
      writeClipboard,
    };
  }

  it("preserves each protocol draft without querying or dispatching", () => {
    const test = harness(validSftp);

    test.controller.switchType("smb");
    test.controller.switchType("sftp");

    expect(test.controller.snapshot().draft).toEqual(validSftp);
    expect(test.query).not.toHaveBeenCalled();
    expect(test.connections.clearForm).not.toHaveBeenCalled();
    expect(test.connections.setForm).not.toHaveBeenCalled();
    expect(test.connections.save).not.toHaveBeenCalled();
    expect(test.writeClipboard).not.toHaveBeenCalled();
    expect(test.executeCommand).not.toHaveBeenCalled();
    expect(test.onMutation).not.toHaveBeenCalled();
  });

  it("fills typed drafts and inline errors from addresses without dispatching", () => {
    const test = harness();

    test.controller.setAddress(
      "sftp://alice@files.example:2222/srv/data",
    );

    expect(test.controller.snapshot()).toMatchObject({
      draft: {
        auto_reconnect: false,
        host: "files.example",
        nickname: "alice@files.example",
        port: 2222,
        remote_root: "/srv/data",
        type: "sftp",
        username: "alice",
      },
      error: null,
    });

    test.controller.setAddress("smb://nas.local/Team%20Files");

    expect(test.controller.snapshot()).toMatchObject({
      draft: { host: "nas.local", share: "Team Files", type: "smb" },
      error: null,
    });
    expect(test.query).toHaveBeenCalledWith({
      SmbMountAssistance: { host: "nas.local", share: "Team Files" },
    });

    test.controller.setAddress(String.raw`\\archive.local\Records`);

    expect(test.controller.snapshot()).toMatchObject({
      draft: { host: "archive.local", share: "Records", type: "smb" },
      error: null,
    });
    expect(test.query).toHaveBeenCalledWith({
      SmbMountAssistance: { host: "archive.local", share: "Records" },
    });

    test.query.mockClear();
    test.controller.setAddress("nfs://files.example/share");

    expect(test.controller.snapshot().error).toBe(
      "Use SFTP, SMB, FTP, FTPS, WebDAV or a UNC address.",
    );

    test.controller.setAddress(
      "sftp://alice:secret@files.example/srv/data",
    );

    expect(test.controller.snapshot().error).toBe(
      "Passwords are not accepted in network addresses.",
    );

    expect(test.query).not.toHaveBeenCalled();
    expect(test.connections.clearForm).not.toHaveBeenCalled();
    expect(test.connections.setForm).not.toHaveBeenCalled();
    expect(test.connections.save).not.toHaveBeenCalled();
    expect(test.writeClipboard).not.toHaveBeenCalled();
    expect(test.executeCommand).not.toHaveBeenCalled();
    expect(test.onMutation).not.toHaveBeenCalled();
  });

  it("blocks invalid SFTP saves and SMB Open before dispatch", async () => {
    const test = harness();

    await test.controller.saveSftp();
    expect(test.controller.snapshot().error).toBe("Enter a nickname.");
    expect(test.connections.clearForm).not.toHaveBeenCalled();

    test.controller.switchType("smb");
    test.controller.setSmb({ host: "nas.local" });
    await test.controller.openSmb();
    expect(test.controller.snapshot().error).toBe("Enter an SMB share.");
    expect(test.query).not.toHaveBeenCalled();
    expect(test.executeCommand).not.toHaveBeenCalled();
  });

  it("fills, saves, then reports an SFTP mutation in order", async () => {
    const events: string[] = [];
    const test = harness(validSftp);
    test.connections.clearForm.mockImplementation(() => events.push("clear"));
    test.connections.setForm.mockImplementation(() => events.push("set"));
    test.connections.save.mockImplementation(async () => {
      events.push("save");
    });
    test.onMutation.mockImplementation(() => events.push("mutation"));

    await test.controller.saveSftp();

    expect(events).toEqual(["clear", "set", "save", "mutation"]);
    expect(test.connections.setForm).toHaveBeenCalledWith({
      auto_reconnect: true,
      host: "files.example",
      kind: "sftp",
      nickname: "Work files",
      port: 2222,
      remote_root: "/srv/data",
      username: "alice",
    });
    expect(test.controller.snapshot().error).toBeNull();
  });

  it("auto-queries SMB, copies the command, and opens without claiming the file manager opened", async () => {
    const plan: SmbMountAssistance = {
      command: "gio mount 'smb://nas.local/Team%20Files'",
      os: "linux",
      url: "smb://nas.local/Team%20Files",
    };
    const test = harness({
      host: "",
      share: "",
      type: "smb",
    });
    test.query.mockResolvedValue({ SmbMountAssistance: plan });

    test.controller.setSmb({ host: "nas.local", share: "Team Files" });
    expect(test.query).toHaveBeenCalledWith({
      SmbMountAssistance: { host: "nas.local", share: "Team Files" },
    });
    await vi.waitFor(() => {
      expect(test.controller.snapshot().plan).toEqual(plan);
    });

    await test.controller.copySmbCommand();
    expect(test.writeClipboard).toHaveBeenCalledWith(plan.command);
    expect(test.controller.snapshot().announcement).toBe("Command copied.");

    await test.controller.openSmb();
    expect(test.executeCommand).toHaveBeenCalledWith(
      "locations.open_smb_assist",
      { host: "nas.local", share: "Team Files" },
    );
    expect(test.controller.snapshot().announcement).not.toBe(
      "System file manager opened.",
    );
    expect(test.controller.snapshot().announcement).toBe("");
    expect(test.controller.snapshot().error).toBeNull();
  });

  it("disposes endpoint state so an old plan query cannot publish after reset", async () => {
    const old = deferred<QueryResult>();
    const current = deferred<QueryResult>();
    const query = vi
      .fn<(request: Query) => Promise<QueryResult>>()
      .mockReturnValueOnce(old.promise)
      .mockReturnValueOnce(current.promise);
    const disposedHosts: string[] = [];
    let disposedGates = 0;
    const controller = createAddNetworkLocationDialogController(
      { host: "old.local", share: "Old", type: "smb" },
      {
        connections: {
          clearForm: vi.fn(),
          setForm: vi.fn(),
          save: vi.fn(async () => undefined),
        },
        createSmbActionGate: () => {
          const gate = createSmbMountActionGate();
          return {
            ...gate,
            dispose: () => {
              disposedGates += 1;
              gate.dispose();
            },
          };
        },
        createSmbController: (host) => {
          const smb = createSmbMountAssistanceController(host, query);
          return {
            ...smb,
            dispose: () => {
              disposedHosts.push(host);
              smb.dispose();
            },
          };
        },
        executeCommand: vi.fn(async () => null),
        onMutation: vi.fn(),
        writeClipboard: vi.fn(async () => undefined),
      },
    );

    const oldPreview = controller.previewSmb();
    controller.setSmb({ host: "current.local", share: "Current" });
    expect(disposedHosts).toEqual(["old.local"]);
    expect(disposedGates).toBe(1);

    old.resolve({
      SmbMountAssistance: {
        command: "old",
        os: "linux",
        url: "smb://old.local/Old",
      },
    });
    await oldPreview;
    expect(controller.snapshot()).toMatchObject({
      draft: { host: "current.local", share: "Current", type: "smb" },
      plan: null,
    });

    current.resolve({
      SmbMountAssistance: {
        command: "current",
        os: "linux",
        url: "smb://current.local/Current",
      },
    });
    await vi.waitFor(() => {
      expect(controller.snapshot().plan?.command).toBe("current");
    });
  });
});

describe("address-first editor drafts and pre-dispatch validation", () => {
  // Derived here so the fixture, not the brief, decides what "out of range" is.
  const outOfRangePort = 65_535 + 1;

  function editorHarness(
    initial: NetworkLocationDraft = defaultSftpNetworkLocationDraft(),
    pane?: "left" | "right",
  ) {
    const executeCommand = vi.fn<
      (id: string, args?: Record<string, unknown>) => Promise<unknown>
    >(async () => null);
    const onOpened = vi.fn();
    const connections = {
      clearForm: vi.fn(),
      setForm: vi.fn(),
      save: vi.fn(async () => undefined),
    };
    const controller = createAddNetworkLocationDialogController(initial, {
      connections,
      createSmbActionGate: createSmbMountActionGate,
      createSmbController: (host) =>
        createSmbMountAssistanceController(host, vi.fn()),
      executeCommand,
      onOpened,
      pane,
    });
    return { connections, controller, executeCommand, onOpened };
  }

  const sftpDraft: SftpNetworkLocationDraft = {
    auto_reconnect: false,
    host: "files.example",
    nickname: "Work",
    port: 2222,
    remote_root: "/srv/data",
    type: "sftp",
    username: "alice",
  };

  it("marks Port for an out-of-range address port and refuses dispatch without erasing input", async () => {
    const test = editorHarness(sftpDraft);
    const address = `sftp://alice@files.example:${outOfRangePort}/srv/data`;

    test.controller.setAddress(address);

    expect(test.controller.snapshot()).toMatchObject({
      address,
      draft: sftpDraft,
      validation: { field: "port", message: "Enter a port from 1 to 65535" },
    });

    await test.controller.connectOpen();

    expect(test.onOpened).not.toHaveBeenCalled();
    expect(test.executeCommand).not.toHaveBeenCalled();
    expect(test.connections.save).not.toHaveBeenCalled();
  });

  it("keeps the entered draft when a later address cannot be parsed", () => {
    const test = editorHarness(sftpDraft);
    const address = "nfs://files.example/srv";

    test.controller.setAddress(address);

    expect(test.controller.snapshot()).toMatchObject({
      address,
      draft: sftpDraft,
      validation: {
        field: "host",
        message: "Use SFTP, SMB, FTP, FTPS, WebDAV or a UNC address.",
      },
    });
  });

  it("uses explicit TLS after replacing an implicit address", () => {
    const { controller } = editorHarness({ type: "smb", host: "", share: "" });
    controller.switchType("ftps");
    controller.setSftp({ tls_mode: "implicit", port: 990 });
    controller.setAddress("ftps://alice@files.example/Team Files");
    expect(controller.snapshot().draft).toMatchObject({ type: "ftps", tls_mode: "explicit", port: 21 });
  });

  it("round trips copied implicit FTPS settings and escaped names", () => {
    const address = connectionAddress({ kind: "ftps", username: "alice@example.org", host: "files.example",
      port: 990, remote_root: "/Team Files/%25", tls_mode: "implicit" });
    expect(address).toMatch(/^ftps-implicit:/);
    expect(parseNetworkLocationAddress(address)).toMatchObject({ ok: true, draft: {
      type: "ftps", tls_mode: "implicit", port: 990, remote_root: "/Team Files/%25", username: "alice@example.org",
    } });
  });

  it("restores each protocol draft across a switch without crossing credentials", () => {
    const test = editorHarness({ host: "", share: "", type: "smb" });

    test.controller.setSmb({ host: "nas.local", share: "Team Files" });
    test.controller.switchType("sftp");
    test.controller.setSftp({
      host: "files.example",
      port: 2222,
      remote_root: "/srv",
      username: "alice",
    });
    test.controller.switchType("smb");

    expect(test.controller.snapshot().draft).toEqual({
      host: "nas.local",
      share: "Team Files",
      type: "smb",
    });

    test.controller.switchType("sftp");

    expect(test.controller.snapshot().draft).toMatchObject({
      host: "files.example",
      port: 2222,
      remote_root: "/srv",
      type: "sftp",
      username: "alice",
    });
    expect(JSON.stringify(test.controller.snapshot().draft)).not.toMatch(
      /secret|password/i,
    );
  });

  it("keeps a bare host under the explicitly selected protocol", () => {
    const test = editorHarness({ host: "", share: "", type: "smb" });

    test.controller.setAddress("files.example");

    expect(test.controller.snapshot().draft).toEqual({
      host: "files.example",
      share: "",
      type: "smb",
    });
  });

  it("rejects a credential-bearing address before dispatch without echoing the secret", async () => {
    const secret = "correct-horse-battery-staple";

    for (const address of [
      `sftp://alice:${secret}@files.example/srv`,
      `smb://alice:${secret}@nas.local/Team`,
    ]) {
      const test = editorHarness({ host: "old.local", share: "Old", type: "smb" });

      test.controller.setAddress(address);
      const snapshot = test.controller.snapshot();

      expect(snapshot.error).toBe(
        "Passwords are not accepted in network addresses.",
      );
      expect(snapshot.error).not.toContain(secret);
      expect(snapshot.address).not.toContain(secret);
      expect(snapshot.validation).toEqual({
        field: "host",
        message: "Passwords are not accepted in network addresses.",
      });

      await test.controller.connectOpen();

      expect(test.executeCommand).not.toHaveBeenCalled();
      expect(test.onOpened).not.toHaveBeenCalled();
    }
  });

  it("reports the invoking pane for the visible target choice", () => {
    expect(editorHarness(undefined, "right").controller.snapshot().pane).toBe(
      "right",
    );
    expect(editorHarness().controller.snapshot().pane).toBeNull();
  });
});

it("updates generated names while typing an address and preserves an explicitly edited name", () => {
  const controller = createAddNetworkLocationDialogController(defaultSftpNetworkLocationDraft(), {
    connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn() }, executeCommand: vi.fn(),
    createSmbActionGate: createSmbMountActionGate,
    createSmbController: (host) => createSmbMountAssistanceController(host, vi.fn()),
  });
  controller.setAddress("sftp://alice@f");
  controller.setAddress("sftp://alice@files.example");
  expect(controller.snapshot().draft.nickname).toBe("alice@files.example");
  controller.setSftp({ username: "bob" });
  expect(controller.snapshot().draft.nickname).toBe("bob@files.example");
  controller.setSaveLocation(true);
  controller.setSftp({ nickname: "Work" });
  controller.setAddress("sftp://carol@other.example");
  expect(controller.snapshot().draft.nickname).toBe("Work");
});
