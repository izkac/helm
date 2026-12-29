import { describe, expect, it } from "vitest";

import {
  connectionsAutorunSucceeded,
  type ConnectionsAutorunObservation,
} from "./overlays/autorun-proof";

const observed = (): ConnectionsAutorunObservation => ({
  saved: true,
  tofuAccepted: true,
  connected: true,
  credentialPresent: true,
  remoteListingOk: true,
  paneKind: "Sftp",
  paneLabel: "autorun-fixture",
  expectedPaneLabel: "autorun-fixture",
  disconnected: true,
  deleted: true,
  mismatchRefused: true,
});

describe("connections autorun pane identity", () => {
  it("requires the fresh core PaneChrome kind and saved nickname", () => {
    expect(connectionsAutorunSucceeded(observed())).toBe(true);

    const constantLabel = observed();
    constantLabel.paneLabel = "SFTP";
    expect(connectionsAutorunSucceeded(constantLabel)).toBe(false);

    const wrongKind = observed();
    wrongKind.paneKind = "Local";
    expect(connectionsAutorunSucceeded(wrongKind)).toBe(false);
  });
});
