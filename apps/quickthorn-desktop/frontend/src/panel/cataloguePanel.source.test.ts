/**
 * Source audit for the catalogue pane surface (task 5.2).
 *
 * The shell has no DOM-render unit harness (vitest runs in `node`), so the
 * DOM glue is audited here the same way `FilePanel.*.source.test.ts` audits
 * the file pane: the wiring that a no-op refactor would silently drop.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";



const panel = readFileSync(new URL("./CataloguePanel.tsx", import.meta.url), "utf8");
const model = readFileSync(new URL("./cataloguePanel.ts", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("catalogue pane mounting", () => {
  it("replaces the placeholder body with the real catalogue pane for both typed routes", () => {
    expect(main).toContain('import { CataloguePanel, type OpenTarget } from "./panel/CataloguePanel.tsx"');
    expect(main).toContain("<CataloguePanel");
    expect(main).toContain("route={tab().route}");
    expect(main).not.toContain('<p class="empty-state__hint">Network catalogue</p>');
  });

  it("keeps the one shared gateway as the only command path", () => {
    expect(panel).toContain("commandGateway");
    expect(panel).not.toMatch(/\bfrom "\.\.\/api"/);
    expect(model).toContain('import { query } from "../api"');
    expect(model).toContain("commandGateway.dispatch");
    expect(model).toContain("commandGateway.execute");
  });
});

describe("one browsing composition", () => {
  it("combines the saved, session and nearby sections without tabs", () => {
    expect(panel).not.toContain('role="tablist"');
    expect(panel).toContain("<strong>Saved locations</strong>");
    expect(panel).toContain("<strong>Connected this session</strong>");
    expect(panel).toContain("<strong>Nearby servers</strong>");
    expect(panel).toContain("controller.sections(");
  });

  it("puts the exact address under a saved location and protocols beside a server", () => {
    expect(panel).toContain('class="catalogue__name"');
    expect(panel).toContain('class="catalogue__secondary"');
    expect(panel).toContain("catalogueRowSecondary(row) : row.address");
    expect(panel).toContain('class="catalogue__state"');
    expect(panel).toContain("catalogueTypeLabel(");
    expect(panel).toContain("catalogueRowState(");
    expect(panel).toContain("catalogueRowSecondary(");
    expect(panel).toContain("catalogueRowAriaLabel(");
  });

  it("gives every row exactly one overflow trigger and no expanded action bar", () => {
    expect(panel.match(/data-testid=\{catalogueRowMenuTestId\(/g) ?? []).toHaveLength(1);
    expect(panel).toContain("aria-haspopup=\"menu\"");
    expect(panel).toContain("<ContextMenu");
    expect(panel).not.toContain("network-places__actions");
  });

  it("carries no capacity track or capacity copy on a catalogue route", () => {
    expect(panel).not.toContain("location-space-track");
    expect(panel).not.toContain("location-space-fill");
    expect(panel).not.toContain("capacityCopy");
    expect(panel).not.toContain("usedRatio");
    expect(model).not.toContain("capacityPresentation");
  });

  it("offers filter, Refresh and Stop search on the discovery view only", () => {
    expect(panel).toContain('"catalogue-filter"');
    expect(panel).toContain('data-testid="catalogue-refresh"');
    expect(panel).toContain('data-testid="catalogue-stop"');
    expect(panel).toContain("controller.refreshDiscovery()");
    // Typing is not navigation: the draft is held and committed once.
    expect(panel).toContain("controller.draftFilter(value)");
    expect(panel).toContain("controller.commitFilter(value, props.route)");
    expect(panel).toContain("controller.stopDiscovery()");
    expect(model).toContain('"locations.refresh_discovery"');
    expect(model).toContain('"locations.stop_discovery"');
  });
});

describe("server share view", () => {
  it("drills in with breadcrumb, Back, filter, Refresh and manual share entry", () => {
    expect(panel).toContain('<NetworkHeader side={props.side} title="Network"');
    expect(panel).toContain('data-testid="catalogue-back"');
    expect(panel).toContain('"catalogue-share-filter"');
    expect(panel).toContain('data-testid="catalogue-share-refresh"');
    expect(panel).toContain('data-testid="catalogue-manual-share"');
    expect(panel).toContain('props.onBack');
    expect(model).toContain('"locations.browse_shares"');
    // One exact-share open; core resolves mount / no mount / ambiguous.
    expect(model).toContain("openSmbMountAssistance(");
    expect(panel).toContain("controller.openShare(share.host, share.share)");
    expect(panel).not.toContain("mounts: share.mounts.map(");
  });

  it("keeps Share / Status / menu columns with the address on the second line", () => {
    expect(panel).toContain('class="catalogue__share-name"');
    expect(panel).toContain("share.share");
    expect(panel).toContain("shareRowState(");
    expect(panel).toContain('class="catalogue__secondary">{share.address}</span>');
    expect(panel).toContain("copyAddress(share.address)");
  });

  it("follows core's pending browse marker rather than command acceptance", () => {
    // "Browsing" is core's own `ShareBrowseState.pending`, not "our command
    // call returned" — the bounded worker runs outside the workspace lock.
    // One reader of that marker, shared with the setup dialog.
    const networkShares = readFileSync(new URL("../overlays/networkShares.ts", import.meta.url), "utf8");
    expect(networkShares).toContain("browse?.pending === true");
    expect(model).toContain("isServerBrowsing(snapshot, server.host)");
    expect(panel).toContain("shareView().pending");
    expect(panel).not.toMatch(/browsing\s*=\s*true/);
  });
});

describe("stable keyboard focus", () => {
  it("routes arrow keys, Enter, Shift+F10 and Escape through the stable row id", () => {
    // Arrows, Home/End, Enter and Backspace are named in catalogueKeys.ts
    // (unit-tested there) so the shell can hand them over too (NW3).
    expect(panel).toContain("catalogueKeyAction(event)");
    expect(panel).toContain("moveCatalogueKeyCursor(");
    expect(panel).toContain("registerCatalogueKeys(props.side");
    expect(panel).toContain("resolveCatalogueCursor(");
    expect(panel).toContain('event.key === "F10" && event.shiftKey');
    expect(panel).toContain('event.key === "ContextMenu"');
    expect(panel).toContain('event.key === "Escape"');
    expect(panel).toContain("data-row-id={");
  });

  it("restores focus by row id after a refresh and after the row menu closes", () => {
    expect(panel).toContain("focusRowById");
    expect(panel).toContain("returnFocusId");
  });
});

describe("file mutation availability on catalogue routes", () => {
  it("disables the file-only shortcut bar entries instead of offering them", () => {
    const roster = readFileSync(new URL("../fnbar/shortcutRoster.ts", import.meta.url), "utf8");
    const bar = readFileSync(new URL("../fnbar/FunctionKeyBar.tsx", import.meta.url), "utf8");
    expect(roster).toContain("CATALOGUE_UNAVAILABLE_COMMAND_IDS");
    expect(roster).toContain("catalogueRouteUnavailableReason");
    expect(bar).toContain("props.unavailableIds");
    expect(bar).toContain("disabled={");
    expect(bar).toContain("aria-disabled=");
    expect(main).toContain("unavailableIds={");
  });
});

describe("catalogue styling uses tokens only", () => {
  it("keeps every catalogue rule free of colour literals", () => {
    const rules = styles.match(/\.catalogue[^{]*\{[^}]*\}/gs)?.join("\n") ?? "";
    expect(rules.length).toBeGreaterThan(0);
    expect(rules).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
  });
});
