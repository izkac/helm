/** What a Network row's menu offers (review 2026-11-19, NW6). */
import { describe, expect, it } from "vitest";

import type { CatalogueRow } from "../generated/api";
import { catalogueRowActions } from "./cataloguePanel";

function row(overrides: Partial<CatalogueRow> = {}): CatalogueRow {
  return {
    id: "ep:sftp:devbox.local:22",
    label: "devbox",
    host: "devbox.local",
    share: null,
    address: "sftp://devbox.local:22",
    protocol: "sftp",
    observation: "found_nearby",
    observed_at_ms: null,
    saved_nicknames: [],
    mounts: [],
    capabilities: { browsable_server: false, connect_supported: true, disconnect_supported: false, reason: null },
    ...overrides,
  };
}

describe("catalogueRowActions", () => {
  it("offers Connect and Save on a nearby server Quickthorn can connect to", () => {
    expect(catalogueRowActions(row())).toEqual(["connect", "save"]);
  });

  it("offers Connect, Edit and Forget on a saved, disconnected server", () => {
    expect(catalogueRowActions(row({ saved_nicknames: ["Dev"] }))).toEqual(["connect", "edit", "forget"]);
  });

  it("drops Connect once the place is mounted; Open covers it", () => {
    const mounted = row({
      saved_nicknames: ["Dev"],
      mounts: [{ location_id: "loc:1", label: "Dev", root: "/", disconnect_supported: true, disconnect_reason: null }] as CatalogueRow["mounts"],
    });
    expect(catalogueRowActions(mounted)).toEqual(["edit", "forget"]);
  });

  it("leaves a browsable SMB server to Browse server, but lets it be saved", () => {
    const smb = row({
      protocol: "smb",
      capabilities: { browsable_server: true, connect_supported: false, disconnect_supported: false, reason: null },
    });
    expect(catalogueRowActions(smb)).toEqual(["save"]);
  });

  it("offers nothing extra for a service Quickthorn cannot use, or an ambiguous saved row", () => {
    const external = row({
      protocol: "external",
      capabilities: { browsable_server: false, connect_supported: false, disconnect_supported: false, reason: "no" },
    });
    expect(catalogueRowActions(external)).toEqual([]);
    expect(catalogueRowActions(row({ saved_nicknames: ["A", "B"] }))).toEqual(["connect"]);
  });
});
