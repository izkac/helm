/**
 * LocationsOverlay capacity rows.
 *
 * Rewritten for workspace-network-browser task 5.1: the switcher still shows
 * the capacity the platform already measured for a local drive, and still
 * refuses to invent one it did not. What it no longer does is read capacity
 * for a *network* endpoint — those rows carry one short state instead.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import {
  composeLocationStrip,
  locationProviderKind,
  locationRowAriaLabel,
} from "../panel/paneLocations";
import { composeSwitcherGroups } from "./locationsSwitcher";

const component = readFileSync(new URL("./LocationsOverlay.tsx", import.meta.url), "utf8");
const model = readFileSync(new URL("./locationsSwitcher.ts", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("LocationsOverlay capacity rows", () => {
  it("maps every mounted location kind to the shared provider glyph vocabulary", () => {
    expect((["System", "Local", "Network", "Remote"] as const).map(locationProviderKind)).toEqual([
      "System",
      "Local",
      "Network",
      "Sftp",
    ]);
  });

  it("includes capacity in mounted row labels without changing connection labels", () => {
    const [mounted, connection] = composeLocationStrip(
      [{
        id: "loc:local:/",
        label: "Fixture drive",
        root: "/",
        kind: "Local",
        availability: "Available",
        total_bytes: 256 * 1024 ** 3,
        available_bytes: 12 * 1024 ** 3,
      }],
      [{
        id: "c-fixture-box",
        nickname: "box",
        host: "box.test",
        port: 22,
        username: "me",
        remote_root: "/",
        auto_reconnect: false,
        kind: "sftp",
        credential_present: true,
        location_id: "loc:sftp:me@box.test:22/",
        connected: false,
        availability: "Unknown",
      }],
    );

    expect(mounted).toBeDefined();
    expect(connection).toBeDefined();
    if (!mounted || !connection) throw new Error("capacity row fixtures were not composed");
    expect(locationRowAriaLabel(mounted)).toBe("Fixture drive: Available; 12 GB free of 256 GB; Open");
    expect(locationRowAriaLabel(connection)).toBe("box: Availability unknown; Disconnected — Connect");
  });

  it("renders the shared provider geometry, cached capacity copy, and only determinate fills", () => {
    // The glyph kind is chosen once, in the model, from the platform's kind.
    expect(model).toContain("locationProviderKind(item.kind)");
    expect(component).toContain("providerGlyph(row.glyph)");
    expect(component).toContain('data-testid="location-provider-glyph"');
    expect(component).toContain("row.capacityCopy");
    expect(component).toContain('data-testid="location-space-track"');
    expect(component).toContain('data-testid="location-space-fill"');
    expect(component).toContain("row.usedRatio != null");
    expect(component).toContain("switcherRowAriaLabel(row)");
  });

  it("carries capacity only for a measured device row, never for a network endpoint", () => {
    const [measured, unmeasured] = composeSwitcherGroups({
      locations: composeLocationStrip(
        [
          { id: "a", label: "Measured", root: "/", kind: "Local", availability: "Available", total_bytes: 100, available_bytes: 40 },
          { id: "b", label: "Unmeasured", root: "/b", kind: "Local", availability: "Available", total_bytes: null, available_bytes: null },
        ],
        [],
      ),
      catalogue: [],
      filter: "",
    })[0]!.rows;

    expect(measured?.capacityCopy).toBe("40 B free of 100 B");
    expect(measured?.usedRatio).toBeCloseTo(0.6);
    expect(unmeasured?.capacityCopy).toBeNull();
    expect(unmeasured?.usedRatio).toBeNull();

    const endpoint = composeSwitcherGroups({
      locations: [],
      catalogue: [{
        id: "ep:smb:atheneum.local/multimedia", label: "Multimedia", host: "atheneum.local", share: "multimedia",
        address: "smb://atheneum.local/multimedia", protocol: "smb", observation: "not_observed", observed_at_ms: null,
        saved_nicknames: ["Multimedia"], mounts: [],
        capabilities: { browsable_server: true, connect_supported: false, disconnect_supported: false, reason: null },
      }],
      filter: "",
    })[0]!.rows[0];
    expect(endpoint?.capacityCopy).toBeNull();
    expect(endpoint?.state).toBe("Not connected");
  });

  it("uses the existing progress colors for a slim location capacity track", () => {
    const rules = styles.match(/\.locations-menu__space-[^{]+\{[^}]*\}/gs)?.join("\n") ?? "";
    expect(rules).toContain("height: 4px");
    expect(rules).toContain("background: var(--action-track)");
    expect(rules).toContain("background: var(--action)");
    expect(rules).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|hsla?\(/i);
  });
});
