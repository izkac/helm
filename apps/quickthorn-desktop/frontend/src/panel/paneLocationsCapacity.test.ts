import { describe, expect, it } from "vitest";

import type { LocationInfo } from "../generated/api";
import {
  capacityPresentation,
  composeLocationStrip,
  usedSpaceRatio,
} from "./paneLocations";

const GIB = 1024 ** 3;

const location = (partial: Partial<LocationInfo> = {}): LocationInfo => ({
  id: "loc:local:/",
  label: "Fixture drive",
  root: "/",
  kind: "Local",
  availability: "Available",
  ...partial,
});

describe("location capacity presentation", () => {
  it("formats capacity in the pane's size family (UX-22)", () => {
    expect(capacityPresentation(256 * GIB, 12 * GIB).copy).toBe("12 GB free of 256 GB");
    expect(capacityPresentation(2 * GIB, 1.5 * GIB).copy).toBe("1.5 GB free of 2.0 GB");
  });

  it("computes used space and clamps inconsistent available values", () => {
    expect(usedSpaceRatio(256 * GIB, 64 * GIB)).toBe(0.75);
    expect(usedSpaceRatio(256 * GIB, 300 * GIB)).toBe(0);
    expect(usedSpaceRatio(256 * GIB, -1)).toBe(1);
    expect(usedSpaceRatio(0, 0)).toBeNull();
    expect(usedSpaceRatio(256 * GIB, null)).toBeNull();
    expect(usedSpaceRatio(undefined, 64 * GIB)).toBeNull();
  });

  it("labels missing or incomplete capacity as unknown without a determinate ratio", () => {
    expect(capacityPresentation(undefined, undefined)).toEqual({ copy: "Space unknown", usedRatio: null });
    expect(capacityPresentation(256 * GIB, null)).toEqual({ copy: "Space unknown", usedRatio: null });
  });

  it("keeps a known zero-byte capacity distinct from unknown space", () => {
    expect(capacityPresentation(0, 0)).toEqual({ copy: "0 B free of 0 B", usedRatio: null });
  });

  it("projects raw and displayed capacity onto mounted rows only", () => {
    const [mounted, unknown, connection] = composeLocationStrip(
      [
        location({ total_bytes: 256 * GIB, available_bytes: 12 * GIB }),
        location({ id: "loc:network:/share", label: "Share", root: "/share", kind: "Network" }),
      ],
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

    expect(mounted).toMatchObject({
      action: "open",
      totalBytes: 256 * GIB,
      availableBytes: 12 * GIB,
      capacityCopy: "12 GB free of 256 GB",
      usedRatio: 0.953125,
    });
    expect(unknown).toMatchObject({
      action: "open",
      totalBytes: null,
      availableBytes: null,
      capacityCopy: "Space unknown",
      usedRatio: null,
    });
    expect(connection).not.toHaveProperty("capacityCopy");
    expect(connection).not.toHaveProperty("usedRatio");
  });
});
