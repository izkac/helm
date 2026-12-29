import { describe, expect, it } from "vitest";

import {
  captureNetworkingAdvisoryState,
  networkingAdvisoryStateUnchanged,
  networkingAutorunSucceeded,
  type NetworkingAutorunFixture,
  type NetworkingAutorunObservation,
} from "./networking-autorun";
import type { ConnectionInfo, WorkspaceSnapshot } from "./generated/api";

const fixture: NetworkingAutorunFixture = {
  reachableLabel: "Office-NAS mounted",
  reachableRoot: "/fixture/office-nas",
  reachableLocationId: "loc:/fixture/office-nas",
  unavailableLabel: "Offline NAS",
  smbHost: "office-nas.local.",
  sftpHost: "sftp-fixture.local.",
  sftpNickname: "Build-SFTP",
  manualSftpAddress: "sftp://manual-user@manual-sftp.local:2202/incoming",
  manualSftpNickname: "Manual SFTP",
  manualSftpHost: "manual-sftp.local",
  manualSftpPort: 2202,
  manualSftpUsername: "manual-user",
  manualSftpRemoteRoot: "/incoming",
  manualSftpAutoReconnect: true,
  extraServiceType: "_webdav._tcp.local.",
  extraHost: "archive-nas.local.",
  deviceLabel: "Acme Archive Appliance",
  deviceInfoServiceType: "_device-info._tcp.local.",
  wsdServiceType: "ws-discovery:pub-computer",
  wsdHost: "192.0.2.44",
  partialErrorService: "ws-discovery",
  expectedDiscoveryCount: 4,
};

const observed = (): NetworkingAutorunObservation => ({
  lateArrival: true,
  eventQuery: true,
  menuLive: true,
  mdnsExtra: true,
  wsComputer: true,
  deviceLabel: true,
  deviceInfoAbsent: true,
  advisoryInert: true,
  partialError: true,
  sftpPrefill: true,
  manualDialog: true,
  manualAddressFilled: true,
  manualSaved: true,
  manualPaneUnchanged: true,
  manualCredentialsPresent: false,
  manualConnectionCountBefore: 0,
  manualConnectionCountAfter: 1,
  savedNickname: fixture.manualSftpNickname,
  savedHost: fixture.manualSftpHost,
  savedPort: fixture.manualSftpPort,
  savedUsername: fixture.manualSftpUsername,
  savedRemoteRoot: fixture.manualSftpRemoteRoot,
  savedAutoReconnect: fixture.manualSftpAutoReconnect,
  savedCredentialPresent: false,
  savedConnected: false,
  discoveryCount: fixture.expectedDiscoveryCount,
  smbHost: fixture.smbHost,
  smbLocationId: fixture.reachableLocationId,
  sftpHost: fixture.sftpHost,
  partialErrorService: fixture.partialErrorService,
  reachableAvailability: "Available",
  unavailableAvailability: "Unavailable",
  prefillNickname: fixture.sftpNickname,
  prefillHost: fixture.sftpHost,
  prefillPort: 22,
  prefillUsername: "",
});

describe("networking autorun verdict", () => {
  it("compares only command, pane/path, and saved/connected advisory state", () => {
    const workspace = {
      active_side: "left",
      left: {
        side: "left",
        active_tab: 1,
        tabs: [{
          tab: 1,
          route: { kind: "file", path: "/left" },
          path: "/left",
          sort_key: "Name",
          sort_direction: "Asc",
          total: 1,
        }],
      },
      right: {
        side: "right",
        active_tab: 2,
        tabs: [{
          tab: 2,
          route: { kind: "file", path: "/right" },
          path: "/right",
          sort_key: "Name",
          sort_direction: "Asc",
          total: 1,
        }],
      },
    } as WorkspaceSnapshot;
    const connections = [{
      nickname: "saved",
      location_id: "loc:saved",
      connected: false,
      host: "saved.local",
      port: 22,
      username: "alice",
      kind: "sftp",
      auto_reconnect: false,
      availability: "Unknown",
      credential_present: false,
    }] as ConnectionInfo[];
    const before = captureNetworkingAdvisoryState(7, workspace, connections);
    expect(networkingAdvisoryStateUnchanged(before, captureNetworkingAdvisoryState(
      7,
      { ...workspace, quick_view_enabled: true },
      [{ ...connections[0]!, username: "changed-but-not-part-of-the-proof" }],
    ))).toBe(true);
    expect(networkingAdvisoryStateUnchanged(before, captureNetworkingAdvisoryState(
      8,
      workspace,
      connections,
    ))).toBe(false);
    expect(networkingAdvisoryStateUnchanged(before, captureNetworkingAdvisoryState(
      7,
      {
        ...workspace,
        left: {
          ...workspace.left,
          tabs: [{
            ...workspace.left.tabs[0]!,
            route: { kind: "file", path: "/changed" },
            path: "/changed",
          }],
        },
      },
      connections,
    ))).toBe(false);
    expect(networkingAdvisoryStateUnchanged(before, captureNetworkingAdvisoryState(
      7,
      workspace,
      [{ ...connections[0]!, connected: true }],
    ))).toBe(false);
  });

  it("requires every late-worker, event-query, live-menu, and SFTP-prefill fact", () => {
    expect(networkingAutorunSucceeded(observed(), fixture)).toBe(true);

    for (const breakFact of [
      (value: NetworkingAutorunObservation) => { value.lateArrival = false; },
      (value: NetworkingAutorunObservation) => { value.eventQuery = false; },
      (value: NetworkingAutorunObservation) => { value.menuLive = false; },
      (value: NetworkingAutorunObservation) => { value.mdnsExtra = false; },
      (value: NetworkingAutorunObservation) => { value.wsComputer = false; },
      (value: NetworkingAutorunObservation) => { value.deviceLabel = false; },
      (value: NetworkingAutorunObservation) => { value.deviceInfoAbsent = false; },
      (value: NetworkingAutorunObservation) => { value.advisoryInert = false; },
      (value: NetworkingAutorunObservation) => { value.partialError = false; },
      (value: NetworkingAutorunObservation) => { value.sftpPrefill = false; },
      (value: NetworkingAutorunObservation) => { value.discoveryCount = 1; },
      (value: NetworkingAutorunObservation) => { value.smbLocationId = null; },
      (value: NetworkingAutorunObservation) => { value.sftpHost = null; },
      (value: NetworkingAutorunObservation) => { value.partialErrorService = null; },
      (value: NetworkingAutorunObservation) => { value.reachableAvailability = "Unknown"; },
      (value: NetworkingAutorunObservation) => { value.unavailableAvailability = "Unknown"; },
      (value: NetworkingAutorunObservation) => { value.prefillNickname = null; },
      (value: NetworkingAutorunObservation) => { value.prefillHost = null; },
      (value: NetworkingAutorunObservation) => { value.prefillPort = null; },
      (value: NetworkingAutorunObservation) => { value.prefillUsername = "someone"; },
    ]) {
      const broken = observed();
      breakFact(broken);
      expect(networkingAutorunSucceeded(broken, fixture)).toBe(false);
    }
  });

  it("requires every broader discovery and inert advisory fact", () => {
    const broaderFixture = {
      ...fixture,
      expectedDiscoveryCount: 4,
      extraServiceType: "_webdav._tcp.local.",
      extraHost: "archive-nas.local.",
      deviceLabel: "Acme Archive Appliance",
      wsdServiceType: "ws-discovery:pub-computer",
      wsdHost: "192.0.2.44",
    } as NetworkingAutorunFixture & {
      extraServiceType: string;
      extraHost: string;
      deviceLabel: string;
      wsdServiceType: string;
      wsdHost: string;
    };
    const broaderObserved = {
      ...observed(),
      discoveryCount: 4,
      mdnsExtra: true,
      wsComputer: true,
      deviceLabel: true,
      deviceInfoAbsent: true,
      advisoryInert: true,
      partialError: true,
    } as NetworkingAutorunObservation & {
      mdnsExtra: boolean;
      wsComputer: boolean;
      deviceLabel: boolean;
      deviceInfoAbsent: boolean;
      advisoryInert: boolean;
      partialError: boolean;
    };

    expect(networkingAutorunSucceeded(broaderObserved, broaderFixture)).toBe(true);
    for (const breakFact of [
      (value: typeof broaderObserved) => { value.mdnsExtra = false; },
      (value: typeof broaderObserved) => { value.wsComputer = false; },
      (value: typeof broaderObserved) => { value.deviceLabel = false; },
      (value: typeof broaderObserved) => { value.deviceInfoAbsent = false; },
      (value: typeof broaderObserved) => { value.advisoryInert = false; },
      (value: typeof broaderObserved) => { value.partialError = false; },
    ]) {
      const broken = { ...broaderObserved };
      breakFact(broken);
      expect(networkingAutorunSucceeded(broken, broaderFixture)).toBe(false);
    }
  });

  it("requires the manual route and exact fresh secret-free SFTP record", () => {
    expect(networkingAutorunSucceeded(observed(), fixture)).toBe(true);

    for (const breakFact of [
      (value: NetworkingAutorunObservation) => { value.manualDialog = false; },
      (value: NetworkingAutorunObservation) => { value.manualAddressFilled = false; },
      (value: NetworkingAutorunObservation) => { value.manualSaved = false; },
      (value: NetworkingAutorunObservation) => { value.manualPaneUnchanged = false; },
      (value: NetworkingAutorunObservation) => { value.manualCredentialsPresent = true; },
      (value: NetworkingAutorunObservation) => { value.manualConnectionCountBefore = 1; },
      (value: NetworkingAutorunObservation) => { value.manualConnectionCountAfter = 0; },
      (value: NetworkingAutorunObservation) => { value.savedNickname = "wrong"; },
      (value: NetworkingAutorunObservation) => { value.savedHost = "wrong"; },
      (value: NetworkingAutorunObservation) => { value.savedPort = 22; },
      (value: NetworkingAutorunObservation) => { value.savedUsername = "wrong"; },
      (value: NetworkingAutorunObservation) => { value.savedRemoteRoot = "/wrong"; },
      (value: NetworkingAutorunObservation) => { value.savedAutoReconnect = false; },
      (value: NetworkingAutorunObservation) => { value.savedCredentialPresent = true; },
      (value: NetworkingAutorunObservation) => { value.savedConnected = true; },
    ]) {
      const broken = observed();
      breakFact(broken);
      expect(networkingAutorunSucceeded(broken, fixture)).toBe(false);
    }
  });
});
