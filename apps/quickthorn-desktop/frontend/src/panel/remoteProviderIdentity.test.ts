import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import type { ProviderKind } from "../generated/api";
import { providerChipClass, providerPresentation } from "./paneLocations";

const panelSource = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("remote provider chip identity", () => {
  it("accents only Network and Sftp kinds", () => {
    const kinds: ProviderKind[] = ["Unknown", "System", "Local", "Network", "Sftp", "Archive", "Virtual"];
    expect(kinds.map((kind) => [kind, providerChipClass(kind)])).toEqual([
      ["Unknown", "panel__provider"],
      ["System", "panel__provider"],
      ["Local", "panel__provider"],
      ["Network", "panel__provider panel__provider--accent"],
      ["Sftp", "panel__provider panel__provider--accent"],
      ["Archive", "panel__provider"],
      ["Virtual", "panel__provider"],
    ]);
  });

  it("renders the core label and chooses the accent from provider kind only", () => {
    expect(providerPresentation("Sftp", "Team Vault").label).toBe("Team Vault");
    expect(panelSource).toContain("class={providerChipClass(snapshot().provider_kind)}");
    expect(panelSource).toContain("data-testid={`pane-${props.side}-provider`}");
    expect(panelSource).toContain("providerGlyph(snapshot().provider_kind).paths");
    expect(panelSource).not.toContain("<span>{provider().label}</span>");
    expect(panelSource).not.toMatch(/snapshot\(\)\.(?:host|username|password|credential)/);
  });

  it("uses the shipped accent token without tinting pane chrome or pane edges", () => {
    expect(styles).toMatch(/\.panel__provider--accent\s*\{[^}]*color:\s*var\(--accent\);?[^}]*\}/s);
    expect(styles).not.toMatch(/\.panel__chrome--(?:remote|accent)/);
    expect(styles).not.toMatch(/\.panel--(?:remote|accent)/);
  });
});
