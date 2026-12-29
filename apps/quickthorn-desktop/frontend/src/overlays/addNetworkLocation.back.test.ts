/**
 * Review 2026-11-19, NW1: on the sign-in step, Back left the dialog on a
 * "Connecting · Finished · no credential for …" step with no buttons, which
 * Escape could not close either. Back and Escape must return to the editor.
 */
import { expect, it, vi } from "vitest";

import { createAddNetworkLocationDialogController } from "./addNetworkLocation";
import type { ConnectionAttemptController, ConnectionAttemptObservation } from "./connectionAttempt";
import { createSmbMountActionGate, createSmbMountAssistanceController } from "./smbMount";

function controllerWith(observation: Partial<ConnectionAttemptObservation>) {
  const attempts = {
    snapshot: () => ({ action: "connect_and_open", attempt: 7, error: null, pending: false, mountChoice: null, ...observation }),
    dismissMountChoice: vi.fn(),
    stopWaiting: vi.fn(async () => undefined),
  } as unknown as ConnectionAttemptController;
  return createAddNetworkLocationDialogController(
    { type: "sftp", host: "files.example", username: "alice", port: 22, remoteRoot: "/" } as never,
    { attempts, connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn(async () => undefined) }, pane: "left",
      createSmbActionGate: createSmbMountActionGate, createSmbController: (host: string) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null), writeClipboard: vi.fn(async () => undefined) } as never,
  );
}

it("Back on the sign-in step returns to the editor, not to a finished connecting step", () => {
  const controller = controllerWith({
    surfaces: { connectionFailure: { kind: "credentials_required", reason: "no credential for alice@files.example:22" } } as never,
  });
  expect(controller.snapshot().step).toBe("password");

  controller.abortAuth();

  expect(controller.snapshot().step).toBe("editor");
});

it("a finished attempt that failed to connect can be left for the editor", () => {
  const controller = controllerWith({
    surfaces: { connectionFailure: { kind: "unreachable", reason: "host not found" } } as never,
  });
  expect(controller.snapshot().step).toBe("connecting");

  controller.abortAuth();

  expect(controller.snapshot().step).toBe("editor");
});

/**
 * Review 2026-11-19, NW2: opening a saved SFTP connection from the Network
 * list showed the connect form with user empty, port 22 and start folder "/"
 * instead of the saved user, port and folder.
 */
it("a connect draft that names a saved SFTP connection takes its saved user, port and folder", async () => {
  const saved = { id: "c1", kind: "sftp", nickname: "tester@files.example", host: "files.example", port: 2222, username: "tester", remote_root: "/home/tester", auto_reconnect: false };
  const controller = createAddNetworkLocationDialogController(
    { type: "sftp", nickname: "", host: "files.example", port: 22, username: "", remote_root: "/", auto_reconnect: false, savedNickname: "tester@files.example" },
    { connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn(async () => undefined), refresh: vi.fn(async () => undefined), snapshot: () => ({ connections: [saved], error: null }) }, pane: "left",
      createSmbActionGate: createSmbMountActionGate, createSmbController: (host: string) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null), writeClipboard: vi.fn(async () => undefined) } as never,
  );

  await controller.loadSaved();

  expect(controller.snapshot().draft).toMatchObject({ host: "files.example", port: 2222, username: "tester", remote_root: "/home/tester" });
  expect(controller.snapshot().error ?? null).toBeNull();
});

it("a connect draft naming a connection that is gone keeps its own values without an error", async () => {
  const controller = createAddNetworkLocationDialogController(
    { type: "sftp", nickname: "", host: "files.example", port: 22, username: "", remote_root: "/", auto_reconnect: false, savedNickname: "gone" },
    { connections: { clearForm: vi.fn(), setForm: vi.fn(), save: vi.fn(async () => undefined), refresh: vi.fn(async () => undefined), snapshot: () => ({ connections: [], error: null }) }, pane: "left",
      createSmbActionGate: createSmbMountActionGate, createSmbController: (host: string) => createSmbMountAssistanceController(host, vi.fn()),
      executeCommand: vi.fn(async () => null), writeClipboard: vi.fn(async () => undefined) } as never,
  );

  await controller.loadSaved();

  expect(controller.snapshot().draft).toMatchObject({ port: 22, username: "" });
  expect(controller.snapshot().error ?? null).toBeNull();
});
