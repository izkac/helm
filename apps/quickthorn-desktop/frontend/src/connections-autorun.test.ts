import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ConnectionsAutorunObservation } from "./overlays/autorun-proof";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const { reportConnectionsResult } = await import("./connections-autorun");

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(undefined);
});

describe("reportConnectionsResult", () => {
  it("sends one nested camelCase result payload to the Tauri command", async () => {
    const observed: ConnectionsAutorunObservation = {
      saved: true,
      connected: false,
      credentialPresent: true,
      remoteListingOk: false,
      paneKind: "Sftp",
      paneLabel: "autorun-fixture",
      expectedPaneLabel: "autorun-fixture",
      disconnected: true,
      deleted: false,
      mismatchRefused: true,
      tofuAccepted: false,
    };

    await reportConnectionsResult(observed);

    expect(invokeMock).toHaveBeenCalledWith("report_connections_result", {
      result: {
        ok: false,
        ...observed,
      },
    });
  });
});
