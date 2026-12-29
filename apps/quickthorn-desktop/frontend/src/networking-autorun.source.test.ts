import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = (relative: string) =>
  readFileSync(new URL(relative, import.meta.url), "utf8");

describe("networking desktop autorun wiring", () => {
  it("drives the real composite through broader rendered rows and inert actions", () => {
    const main = source("./main.tsx");
    const shell = source("../../src/lib.rs");
    const rustAutorun = source("../../src/networking_autorun.rs");
    const locationsOverlay = source("./overlays/LocationsOverlay.tsx");
    const locationActions = source("./overlays/locations.ts");
    const acceptance = source("../../src/acceptance.rs");
    const autorun = main.slice(
      main.indexOf("async function runNetworkingAutorun"),
      main.indexOf("async function runConnectionsAutorun"),
    );

    expect(main).toContain("networkingAutorunRequested");
    expect(main).toContain("runNetworkingAutorun");
    expect(main).toContain("reportNetworkingResult");
    expect(autorun).toContain("releaseNetworkingDiscovery");
    expect(autorun).toContain("locationsRevision()");
    expect(autorun).toContain("locationsOverlay.querySelectorAll");
    expect(autorun).toContain("fixture.extraServiceType");
    expect(autorun).toContain("fixture.wsdServiceType");
    expect(autorun).toContain("fixture.deviceLabel");
    expect(autorun).toContain("extraRow.click()");
    expect(autorun).toContain("wsdRow.click()");
    expect(autorun).toContain("coreCommands.issuedCommandCount");
    expect(autorun).toContain("coreCommands.awaitIdle()");
    expect(autorun).toContain("captureNetworkingAdvisoryState");
    expect(autorun).toContain("networkingAdvisoryStateUnchanged");
    expect(autorun).toContain('query("Connections")');
    expect(autorun).toContain("requestAnimationFrame");
    expect(autorun).toContain("sftpRow.click()");
    expect(autorun).toContain('button.textContent?.trim() === "Connect to server"');
    expect(autorun).toContain("manualAddButton.click()");
    expect(autorun).toContain("fixture.manualSftpAddress");
    expect(autorun).toContain('[data-testid="network-location-save-only"]');
    expect(autorun).toContain("manualConnectionsAfter");
    expect(autorun).toContain("manualPaneUnchanged");
    expect(autorun).not.toContain("activateLocationItem(");
    expect(autorun).not.toContain("setLocationsOpen(false)");
    expect(locationsOverlay).not.toContain('execute("locations.discover"');
    for (const forbiddenExternalPath of ["openExternal", "plugin-shell", "shell.open"]) {
      expect(locationsOverlay).not.toContain(forbiddenExternalPath);
      expect(locationActions).not.toContain(forbiddenExternalPath);
      expect(autorun).not.toContain(forbiddenExternalPath);
    }
    expect(shell).toContain("networking_autorun_requested");
    expect(shell).toContain("release_networking_discovery");
    expect(shell).toContain("report_networking_result");
    expect(rustAutorun).toContain("release_networking_discovery");
    expect(rustAutorun).toContain("DiscoverySnapshot::default()");
    expect(rustAutorun).toContain("CompositeDiscoveryProbe::new");
    expect(rustAutorun).toContain("bridge::ask");
    expect(rustAutorun).toContain("Query::DiscoveredLocations");
    expect(rustAutorun).toContain("Query::Connections");
    expect(rustAutorun).toContain("NETWORKING_ADD_LOCATION_OK");
    expect(rustAutorun).toContain("NETWORKING_BROADER_DISCOVERY_OK");
    expect(acceptance).toContain('value == "networking"');
  });
});
