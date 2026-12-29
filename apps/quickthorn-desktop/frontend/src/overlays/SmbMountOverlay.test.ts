import { existsSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const oldOverlay = new URL("./SmbMountOverlay.tsx", import.meta.url);
const overlay = readFileSync(new URL("./AddNetworkLocationOverlay.tsx", import.meta.url), "utf8");
const locations = readFileSync(new URL("./LocationsOverlay.tsx", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const controller = readFileSync(new URL("./smbMount.ts", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("retired standalone SMB presentation", () => {
  it("keeps assistance in the unified overlay and shared controller", () => {
    expect(existsSync(oldOverlay)).toBe(false);
    expect(overlay).toContain('class="shell-overlay add-network-location-overlay"');
    expect(overlay).toContain("createSmbMountActionGate");
    expect(overlay).toContain("createSmbMountAssistanceController");
    expect(controller).toContain("createSmbMountActionGate");
    expect(controller).toContain("createSmbMountAssistanceController");
  });

  it("has only the unified production caller and route", () => {
    expect(locations).toContain("onNetworkLocation: props.onNetworkLocation");
    expect(main).toContain("<AddNetworkLocationOverlay");
    expect(main).not.toContain("SmbMountOverlay");
    expect(main).not.toContain("smbMountOpen");
    expect(main).not.toContain("smbMountHost");
  });

  it("removes the unreachable standalone presentation styles", () => {
    expect(styles).not.toContain(".smb-mount-overlay");
  });
});
