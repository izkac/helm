/**
 * LocationsOverlay production wiring — the compact known-place switcher.
 *
 * Rewritten for workspace-network-browser task 5.1. The expanded in-menu server
 * browser, the Discovered section and the menu's own discovery reads are gone:
 * exploration is the pane's Network route (`CataloguePanel`), and this menu is
 * a switcher over facts core already holds.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const overlay = readFileSync(new URL("./LocationsOverlay.tsx", import.meta.url), "utf8");
const model = readFileSync(new URL("./locationsSwitcher.ts", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("the switcher is a switcher", () => {
  it("shows This device, Saved and only a needed Other connected group", () => {
    expect(overlay).toContain("composeSwitcherGroups");
    expect(model).toContain('"This device"');
    expect(model).toContain('"Saved"');
    expect(model).toContain('"Other connected"');
    expect(overlay).toContain("section.title");
  });

  it("no longer hosts the expanded server browser or a Discovered section", () => {
    expect(overlay).not.toContain("NetworkPlaces");
    expect(overlay).not.toContain("setServerView");
    expect(overlay).not.toContain('aria-label="Discovered locations"');
    expect(overlay).not.toContain("createDiscoverySnapshotRefresh");
    expect(overlay).not.toContain("toDiscoveredLocationItems");
  });

  it("re-reads by revision and never probes, refreshes or reads capacity on open", () => {
    expect(overlay).toContain("props.locationsRevision");
    expect(main).toContain("locationsRevision={locationsRevision()}");
    expect(main).toContain("unlistenLocations");
    expect(main).toContain("onLocationsChanged");
    // The one loader, and it is queries only.
    expect(overlay).toContain("loadSwitcherSnapshot");
    expect(model).not.toContain('execute("locations.discover"');
    expect(model).not.toContain('execute("locations.list"');
    // Only the doc comment may mention the refresh this loader does not do.
    expect(model.replace(/\/\*[\s\S]*?\*\//g, "")).not.toContain("refresh: true");
    expect(model).not.toContain("hydratePaneCapacity");
  });

  it("keeps status and error regions and the arrow/Enter keyboard model", () => {
    expect(overlay).toContain('role="status"');
    expect(overlay).toContain('role="alert"');
    expect(overlay).toContain('event.key === "Escape"');
    expect(overlay).toContain('event.key === "ArrowDown" || event.key === "ArrowUp"');
    expect(overlay).toContain("clampLocationsIndex");
    expect(overlay).toContain("data-location-focus");
  });

  it("discloses the retained bounds a search actually covered", () => {
    expect(overlay).toContain("switcherBoundsCopy");
    expect(model).toContain("retained locations. ");
    expect(model).toContain('"Browse network to search beyond them."');
  });
});

describe("pinned actions match the approved composition (N01)", () => {
  it("pairs Browse network and Connect with icons and keeps management reachable", () => {
    const footer = overlay.slice(overlay.indexOf('<div class="locations-menu__footer">'));
    expect(footer).toContain('data-testid="switcher-browse-network"');
    expect(footer).toContain('<NetworkIcon name="net" /> Browse network');
    expect(footer).toContain('<NetworkIcon name="plus" /> Connect…');
    expect(footer).toContain("handleManualNetworkLocationKey(event, addNetworkLocation)");
    expect(footer).not.toContain('data-testid="switcher-manage-saved"');
    expect(overlay).toContain("manageSaved(row.action.kind");
  });

  it("closes with the keyboard hint line the reference draws", () => {
    const hints = overlay.indexOf('class="locations-menu__hints"');
    expect(hints).toBeGreaterThan(overlay.indexOf('<div class="locations-menu__footer">'));
    for (const hint of ["Choose", "Enter", "Open", "Esc", "Close"]) {
      expect(overlay.slice(hints)).toContain(hint);
    }
    expect(overlay.slice(hints)).toContain('aria-hidden="true"');
  });

  it("sends Browse network to the invoking pane through the registered command", () => {
    expect(overlay).toContain("browseNetworkInPane(props.pane");
    expect(model).toContain('execute("locations.browse_network", { pane })');
  });
});

describe("shell ownership of the handoffs", () => {
  it("keeps one typed-draft owner and adds the Manage saved handoff", () => {
    expect(overlay).toContain("onNetworkLocation: (draft: NetworkLocationDraft) => void");
    expect(overlay).toContain("confirmed = manualNetworkLocationActivation()");
    expect(overlay).toContain("routeLocationActivation(outcome");
    expect(overlay).toContain("onNetworkLocation: props.onNetworkLocation");
    expect(overlay).toContain("props.onManageSaved");
    expect(main).toContain('import { AddNetworkLocationOverlay } from "./overlays/AddNetworkLocationOverlay"');
    expect(main).toContain("createSignal<NetworkLocationDraft | null>(null)");
    expect(main.match(/<AddNetworkLocationOverlay/g)).toHaveLength(1);
    expect(main).toContain("onManageSaved={");
    expect(main).toContain("setConnectionsOpen(true)");
    expect(main).not.toContain("connectionPrefill");
    expect(main).not.toContain("smbMountHost");
  });

  it("routes a doubly-mounted endpoint into the one shared mount chooser", () => {
    expect(overlay).toContain("props.onChooseMount");
    expect(main.match(/<MountChoiceOverlay/g)).toHaveLength(1);
  });
});
