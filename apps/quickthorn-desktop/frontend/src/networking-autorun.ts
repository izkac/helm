/** Bridge and verdict for `QUICKTHORN_UI_AUTORUN=networking`. */
import { invoke } from "@tauri-apps/api/core";

import type {
  ConnectionInfo,
  LocationAvailability,
  WorkspaceSnapshot,
  PaneRoute,
} from "./generated/api";

interface NetworkingAdvisoryState {
  commandCount: number;
  activeSide: WorkspaceSnapshot["active_side"];
  left: { activeTab: number; tabs: Array<{ tab: number; route: PaneRoute }> };
  right: { activeTab: number; tabs: Array<{ tab: number; route: PaneRoute }> };
  connections: Array<{ nickname: string; locationId: string; connected: boolean }>;
}

/** Keep only the state an inert discovery row is forbidden to change. */
export function captureNetworkingAdvisoryState(
  commandCount: number,
  workspace: WorkspaceSnapshot,
  connections: readonly ConnectionInfo[],
): NetworkingAdvisoryState {
  const pane = (value: WorkspaceSnapshot["left"]) => ({
    activeTab: value.active_tab,
    tabs: value.tabs.map(({ tab, route }) => ({ tab, route })),
  });
  return {
    commandCount,
    activeSide: workspace.active_side,
    left: pane(workspace.left),
    right: pane(workspace.right),
    connections: connections.map(({ nickname, location_id, connected }) => ({
      nickname,
      locationId: location_id,
      connected,
    })),
  };
}

export function networkingAdvisoryStateUnchanged(
  before: NetworkingAdvisoryState,
  after: NetworkingAdvisoryState,
): boolean {
  return JSON.stringify(before) === JSON.stringify(after);
}

export interface NetworkingAutorunFixture {
  reachableLabel: string;
  reachableRoot: string;
  reachableLocationId: string;
  unavailableLabel: string;
  smbHost: string;
  assistedSmbHost?: string;
  assistedSmbShare?: string;
  sftpHost: string;
  sftpNickname: string;
  manualSftpAddress: string;
  manualSftpNickname: string;
  manualSftpHost: string;
  manualSftpPort: number;
  manualSftpUsername: string;
  manualSftpRemoteRoot: string;
  manualSftpAutoReconnect: boolean;
  extraServiceType: string;
  extraHost: string;
  deviceLabel: string;
  deviceInfoServiceType: string;
  wsdServiceType: string;
  wsdHost: string;
  partialErrorService: string;
  expectedDiscoveryCount: number;
}

export interface NetworkingAutorunObservation {
  lateArrival: boolean;
  eventQuery: boolean;
  menuLive: boolean;
  mdnsExtra: boolean;
  wsComputer: boolean;
  deviceLabel: boolean;
  deviceInfoAbsent: boolean;
  advisoryInert: boolean;
  partialError: boolean;
  sftpPrefill: boolean;
  manualDialog: boolean;
  manualAddressFilled: boolean;
  manualSaved: boolean;
  manualPaneUnchanged: boolean;
  manualCredentialsPresent: boolean;
  manualConnectionCountBefore: number;
  manualConnectionCountAfter: number;
  savedNickname: string | null;
  savedHost: string | null;
  savedPort: number | null;
  savedUsername: string | null;
  savedRemoteRoot: string | null;
  savedAutoReconnect: boolean | null;
  savedCredentialPresent: boolean | null;
  savedConnected: boolean | null;
  assistedDialog?: boolean;
  assistedPlan?: boolean;
  assistedCopied?: boolean;
  assistedOpened?: boolean;
  assistedCredentialsPresent?: boolean;
  assistedStateUnchanged?: boolean;
  discoveryCount: number;
  smbHost: string | null;
  smbLocationId: string | null;
  assistedSmbHost?: string | null;
  assistedSmbLocationId?: string | null;
  assistedPlanUrl?: string | null;
  assistedPlanCommand?: string | null;
  assistedCopiedCommand?: string | null;
  sftpHost: string | null;
  partialErrorService: string | null;
  reachableAvailability: LocationAvailability | null;
  unavailableAvailability: LocationAvailability | null;
  prefillNickname: string | null;
  prefillHost: string | null;
  prefillPort: number | null;
  prefillUsername: string | null;
}

export function networkingAutorunSucceeded(
  observed: NetworkingAutorunObservation,
  fixture: NetworkingAutorunFixture,
): boolean {
  const manualSucceeded = observed.manualDialog
    && observed.manualAddressFilled
    && observed.manualSaved
    && observed.manualPaneUnchanged
    && !observed.manualCredentialsPresent
    && observed.manualConnectionCountBefore === 0
    && observed.manualConnectionCountAfter === 1
    && observed.savedNickname === fixture.manualSftpNickname
    && observed.savedHost === fixture.manualSftpHost
    && observed.savedPort === fixture.manualSftpPort
    && observed.savedUsername === fixture.manualSftpUsername
    && observed.savedRemoteRoot === fixture.manualSftpRemoteRoot
    && observed.savedAutoReconnect === fixture.manualSftpAutoReconnect
    && observed.savedCredentialPresent === false
    && observed.savedConnected === false;
  const assistedSucceeded = fixture.assistedSmbHost == null || (
    observed.assistedDialog === true &&
    observed.assistedPlan === true &&
    observed.assistedCopied === true &&
    observed.assistedOpened === true &&
    observed.assistedCredentialsPresent === false &&
    observed.assistedStateUnchanged === true
  );
  return (
    observed.lateArrival &&
    observed.eventQuery &&
    observed.menuLive &&
    observed.mdnsExtra &&
    observed.wsComputer &&
    observed.deviceLabel &&
    observed.deviceInfoAbsent &&
    observed.advisoryInert &&
    observed.partialError &&
    observed.sftpPrefill &&
    manualSucceeded &&
    assistedSucceeded &&
    observed.discoveryCount === fixture.expectedDiscoveryCount &&
    observed.smbHost === fixture.smbHost &&
    observed.smbLocationId === fixture.reachableLocationId &&
    observed.sftpHost === fixture.sftpHost &&
    observed.partialErrorService === fixture.partialErrorService &&
    observed.reachableAvailability === "Available" &&
    observed.unavailableAvailability === "Unavailable" &&
    observed.prefillNickname === fixture.sftpNickname &&
    observed.prefillHost === fixture.sftpHost &&
    observed.prefillPort === 22 &&
    observed.prefillUsername === ""
  );
}

export async function networkingAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("networking_autorun_requested");
  } catch {
    return false;
  }
}

export async function networkingAutorunShouldDrive(): Promise<boolean> {
  return invoke<boolean>("networking_autorun_should_drive");
}

export async function loadNetworkingAutorunFixture(): Promise<NetworkingAutorunFixture> {
  return invoke<NetworkingAutorunFixture>("networking_autorun_fixture");
}

/** Release the socket-free acceptance probe after the real overlay is ready. */
export async function releaseNetworkingDiscovery(): Promise<void> {
  await invoke("release_networking_discovery");
}

export async function reportNetworkingResult(
  observed: NetworkingAutorunObservation,
  fixture: NetworkingAutorunFixture,
): Promise<void> {
  await invoke("report_networking_result", {
    result: {
      ok: networkingAutorunSucceeded(observed, fixture),
      ...observed,
    },
  }).catch((error: unknown) => {
    console.error("could not deliver networking autorun result", error);
  });
}
