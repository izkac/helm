/** @vitest-environment jsdom */
/**
 * Rendered-DOM checks for the catalogue pane (task 5.2, review round 1).
 *
 * The rest of `src/panel` is deliberately DOM-free — the windowing contract is
 * arithmetic. These four claims are not: whether a rendered row actually
 * activates, whether a refused open actually puts its reason on screen,
 * whether the narrow layout leaves as many header cells as body cells, and
 * whether Escape actually closes the details panel. A source-text grep passes
 * all four while the pane is broken, which is how the first three shipped.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";

import { CoreCommandGateway } from "../coreCommandGateway";
import type {
  CatalogueResult,
  DiscoveryStatusSnapshot,
  CatalogueRow,
  Command,
  NetworkShares,
  OpenAttempt,
  PaneRoute,
  PaneSide,
  Query,
  QueryResult,
} from "../generated/api";
import { CataloguePanel } from "./CataloguePanel.tsx";

let dispose: (() => void) | undefined;
afterEach(() => {
  vi.restoreAllMocks();
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
});

function row(overrides: Partial<CatalogueRow> = {}): CatalogueRow {
  return {
    id: "ep:smb:atheneum.local",
    label: "atheneum.local",
    host: "atheneum.local",
    share: null,
    address: "smb://atheneum.local",
    protocol: "smb",
    observation: "found_nearby",
    observed_at_ms: null,
    saved_nicknames: [],
    mounts: [],
    capabilities: { browsable_server: true, connect_supported: false, disconnect_supported: false, reason: null },
    ...overrides,
  };
}

const windowOf = (rows: CatalogueRow[], view: "saved_connected" | "nearby" = "nearby"): CatalogueResult => ({
  status: "window", view, rows, offset: 0, generation: 1,
  retained_total: rows.length, matched_total: rows.length, truncated: false,
});

const shares = (error?: string, neverBrowsed = false): NetworkShares => neverBrowsed ? ({
  browse_supported: true,
  browse_reason: null,
  truncated: false,
  servers: [{ host: "atheneum.local", label: "atheneum.local", address: "smb://atheneum.local", truncated: false, shares: [] }],
}) : ({
  browse_supported: true,
  browse_reason: null,
  truncated: false,
  servers: [{
    host: "atheneum.local", label: "atheneum.local", address: "smb://atheneum.local", truncated: false,
    browse: { request_id: 1, truncated: false, pending: false, ...(error == null ? {} : { error }) },
    shares: [{ host: "atheneum.local", share: "storage", address: "smb://atheneum.local/storage", mounts: [], saved_nicknames: [] }],
  }],
});

interface Mounted {
  host: HTMLElement;
  commands: Command[];
  /** How many times the pane asked the shell to re-read the workspace. */
  refreshes: () => number;
  /** Simulate the `LocationsChanged` re-read the shell drives. */
  bumpRevision: () => void;
}

function mountPanel(options: {
  route: PaneRoute;
  side?: PaneSide;
  rows?: CatalogueRow[];
  rowsByView?: Record<string, CatalogueRow[]>;
  outcomes?: OpenAttempt[];
  discovery?: DiscoveryStatusSnapshot;
  browseError?: string;
  /** Core has never listed this server's shares. */
  neverBrowsed?: boolean;
  signInServer?: (host: string) => Promise<"authenticated" | "handed_off" | "cancelled">;
}): Mounted {
  const commands: Command[] = [];
  // The shell's own route, as core would report it back through `Workspace`.
  const [route, setRoute] = createSignal<PaneRoute>(options.route);
  let committed: PaneRoute = options.route;
  let refreshes = 0;
  const [revision, bump] = createSignal(0);
  const gateway = new CoreCommandGateway(async (command) => {
    commands.push(command);
    if (typeof command !== "string" && "NavigateRoute" in command) {
      committed = command.NavigateRoute.route;
    }
    return null;
  });
  const queryCore = async (value: Query): Promise<QueryResult> => {
    if (typeof value !== "string" && "NetworkCatalogue" in value) {
      const view = value.NetworkCatalogue.view;
      const byView = options.rowsByView?.[view];
      // Fresh objects every read, like core's own projection: `<For>` keys by
      // reference, so this is what actually rebuilds the row nodes.
      const base = (options.rows ?? [row()]).filter(item =>
        (view === "saved_connected") === Boolean(item.saved_nicknames.length || item.mounts.length));
      const answer = (byView ?? base).map((item) => ({ ...item }));
      return { NetworkCatalogue: windowOf(answer, view) };
    }
    if (typeof value !== "string" && "DiscoveryStatus" in value) {
      return {
        DiscoveryStatus: options.discovery
          ?? { status: { state: "idle" }, observations: [], round: 0, truncated: false, completion: null },
      };
    }
    if (value === "NetworkShares") return { NetworkShares: shares(options.browseError, options.neverBrowsed) };
    if (value === "OpenOutcomes") return { OpenOutcomes: options.outcomes ?? [] };
    throw new Error(`unexpected query ${JSON.stringify(value)}`);
  };

  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => CataloguePanel({
    get route() { return route(); },
    side: options.side ?? "right",
    get revision() { return revision(); },
    commandGateway: gateway,
    // The shell's one path: re-read the workspace, which republishes the route.
    refreshWorkspace: async () => { refreshes += 1; setRoute(committed); },
    queryCore,
    readOutcomes: async () => options.outcomes ?? [],
    wait: async () => undefined,
    signInServer: options.signInServer,
    onBack: () => undefined,
    onNetworkLocation: () => undefined,
    onChooseMount: () => undefined,
    onOpened: () => undefined,
    onOpenFailure: () => undefined,
  }), host);
  return { host, commands, refreshes: () => refreshes, bumpRevision: () => bump((value) => value + 1) };
}

/** Let the panel's queued reads and effects settle. */
async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => { setTimeout(resolve, 0); });
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

const networkRoute: PaneRoute = { kind: "network", view: "nearby", filter: "", cursor: null };

describe("a rendered row actually activates", () => {
  it("drills a server row into its Server route on click, for the row's own pane", async () => {
    const panel = mountPanel({ route: networkRoute, side: "left" });
    await settle();

    const target = panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:atheneum.local"]');
    expect(target).not.toBeNull();
    target!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await settle();

    expect(panel.commands).toContainEqual({
      NavigateRoute: { pane: "left", route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } },
    });
  });

  it("does the same on Enter, with the cursor on that row", async () => {
    const panel = mountPanel({ route: networkRoute, side: "right" });
    await settle();

    const target = panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:atheneum.local"]');
    target!.dispatchEvent(new FocusEvent("focus", { bubbles: true }));
    target!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();

    expect(panel.commands).toContainEqual({
      NavigateRoute: { pane: "right", route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } },
    });
  });
});

describe("a refused share open reaches the screen", () => {
  it("shows the operating system's own reason instead of reporting success", async () => {
    const panel = mountPanel({
      route: { kind: "server", host: "atheneum.local", filter: "", cursor: null },
      outcomes: [{ host: "atheneum.local", share: "storage", pane: "right", tab: 1, navigated: false, error: "Sign-in was cancelled." }],
    });
    await settle();

    const share = panel.host.querySelector<HTMLElement>('[data-row-id="smb://atheneum.local/storage"]');
    expect(share).not.toBeNull();
    share!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await settle();

    expect(panel.host.querySelector('[role="alert"]')?.textContent).toContain("Sign-in was cancelled.");
  });
});

describe("the narrow layout stays a table", () => {
  it("leaves exactly as many visible header cells as body cells in each row", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();

    expect(panel.host.querySelector(".catalogue__type")).toBeNull();

    const headerCells = panel.host.querySelectorAll(".catalogue__table thead th").length;
    const bodyCells = panel.host.querySelectorAll(".catalogue__table tbody tr")[0]?.children.length ?? 0;
    expect(bodyCells).toBe(headerCells);
  });
});

describe("Escape closes what it opened", () => {
  it("closes the row details panel", async () => {
    const unsupported = row({
      id: "ep:external:files.example.test:443",
      label: "files.example.test",
      protocol: "external",
      address: "webdav://files.example.test:443",
      capabilities: {
        browsable_server: false, connect_supported: false, disconnect_supported: false,
        reason: "Use external client; Quickthorn does not open this service",
      },
    });
    const panel = mountPanel({ route: networkRoute, rows: [unsupported] });
    await settle();

    const target = panel.host.querySelector<HTMLElement>(`[data-row-id="${unsupported.id}"]`);
    target!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await settle();
    expect(panel.host.querySelector('[data-testid="catalogue-detail"]')).not.toBeNull();

    panel.host.querySelector(".catalogue")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await settle();
    expect(panel.host.querySelector('[data-testid="catalogue-detail"]')).toBeNull();
  });
});


describe("a catalogue-owned route change re-renders the pane by itself", () => {
  const savedRow = row({ id: "ep:smb:saved", label: "Saved endpoint", saved_nicknames: ["Saved endpoint"] });
  const nearbyRow = row({ id: "ep:smb:nearby", label: "Nearby endpoint" });

  it("shows saved locations alongside nearby machines and keeps alternative services", async () => {
    const ssh = row({ id: "ssh:nearby", protocol: "sftp", address: "sftp://atheneum.local",
      capabilities: { ...nearbyRow.capabilities, browsable_server: false, connect_supported: true } });
    const panel = mountPanel({
      route: { kind: "network", view: "saved_connected", filter: "", cursor: null },
      rowsByView: { saved_connected: [savedRow], nearby: [ssh, nearbyRow] },
    });
    await settle();
    expect([...panel.host.querySelectorAll("[data-row-id]")].map(node => node.getAttribute("data-row-id")))
      .toEqual([savedRow.id, nearbyRow.id]);
    expect(panel.host.textContent).toContain("SMB · SFTP");
    expect(panel.commands).toEqual([]);
    panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:nearby"]')!.click();
    await settle();
    expect(panel.host.querySelector('[data-row-id="ssh:nearby"]')).not.toBeNull();
    expect(panel.host.querySelector("tr[tabindex='0']")?.getAttribute("data-row-id")).toContain("/storage");
  });

  it("prefers SFTP over an unsupported advertisement on the same machine", async () => {
    const unsupported = row({ protocol: "external", id: "nfs", address: "nfs://atheneum.local",
      capabilities: { ...nearbyRow.capabilities, browsable_server: false, connect_supported: false, reason: "Unsupported" } });
    const ssh = row({ protocol: "sftp", id: "ssh", capabilities: {
      ...nearbyRow.capabilities, browsable_server: false, connect_supported: true,
    } });
    const panel = mountPanel({ route: networkRoute, rows: [unsupported, ssh] });
    await settle();
    expect(panel.host.querySelector("tbody tr")?.getAttribute("data-row-id")).toBe("ssh");
  });

  it("does the same for a committed filter", async () => {
    const panel = mountPanel({
      route: { kind: "network", view: "nearby", filter: "", cursor: null },
      rows: [nearbyRow],
    });
    await settle();

    const input = panel.host.querySelector<HTMLInputElement>('[data-testid="catalogue-filter"]')!;
    input.value = "near";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();

    expect(panel.commands).toEqual([
      { NavigateRoute: { pane: "right", route: { kind: "network", view: "nearby", filter: "near", cursor: null } } },
    ]);
    expect(panel.refreshes()).toBeGreaterThan(0);
  });

  it("keeps the saved network row visible for a pasted Windows path", async () => {
    const saved = row({ address: "smb://studio.invalid/Archive", host: "studio.invalid", share: "Archive",
      saved_nicknames: ["Test archive"] });
    const panel = mountPanel({ route: networkRoute, rows: [saved] });
    await settle();
    const input = panel.host.querySelector<HTMLInputElement>('[data-testid="catalogue-filter"]')!;
    input.value = "\\\\studio.invalid\\Archive";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(panel.host.querySelector(".catalogue__name")?.textContent).toBe("Test archive");
  });

  it("keeps keyboard navigation in Network after the Clear filter button disappears", async () => {
    const panel = mountPanel({ route: { ...networkRoute, filter: "no match" }, rows: [nearbyRow] });
    await settle();
    const clear = panel.host.querySelector<HTMLButtonElement>('[data-testid="catalogue-clear-filter"]')!;
    clear.focus();
    clear.click();
    await settle();
    expect(document.activeElement).toBe(panel.host.querySelector(".net-panel"));
  });

  it("does the same for a server drill-in", async () => {
    const panel = mountPanel({ route: networkRoute, side: "left" });
    await settle();

    panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:atheneum.local"]')!
      .dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await settle();

    expect(panel.refreshes()).toBeGreaterThan(0);
    expect(panel.host.querySelector('[data-testid="catalogue-left"]')?.getAttribute("data-route-kind"))
      .toBe("server");
  });
});

describe("focus returns by stable row id", () => {
  async function focusedPanel() {
    const panel = mountPanel({
      route: networkRoute,
      rows: [row({ id: "ep:smb:one", label: "One" }), row({ id: "ep:smb:two", label: "Two" })],
    });
    await settle();
    const second = panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:two"]')!;
    second.focus();
    second.dispatchEvent(new FocusEvent("focus", { bubbles: true }));
    expect(document.activeElement?.getAttribute("data-row-id")).toBe("ep:smb:two");
    return panel;
  }

  it("puts focus back on the same endpoint when a re-read recreates the row nodes", async () => {
    const panel = await focusedPanel();

    // `<For>` rebuilds every row node, so the focused element leaves the
    // document and the browser drops focus to <body> — the exact shape the
    // native run measured.
    panel.bumpRevision();
    await settle();

    expect(document.activeElement?.getAttribute("data-row-id")).toBe("ep:smb:two");
  });

  it("keeps an open row menu open when the list is read again", async () => {
    // A browser cannot focus the menu while it is hidden for its first placement.
    const focus = HTMLElement.prototype.focus;
    vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
      if (this.closest<HTMLElement>('[role="menu"]')?.style.visibility !== "hidden") focus.call(this);
    });
    const panel = await focusedPanel();
    const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
    panel.host.querySelector<HTMLButtonElement>('[data-row-id="ep:smb:two"] .catalogue__menu-trigger')!.click();
    await settle(); await frame(); await frame();
    expect(document.activeElement?.closest('[role="menu"]')).not.toBeNull();

    // Every computer that discovery finds reads the list again.
    panel.bumpRevision();
    await settle(); await frame(); await frame();

    expect(document.querySelector('[role="menu"]')).not.toBeNull();
    expect(document.activeElement?.closest('[role="menu"]')).not.toBeNull();
  });

  it("does not steal focus from the control the user is actually on", async () => {
    const panel = await focusedPanel();

    const refresh = panel.host.querySelector<HTMLElement>('[data-testid="catalogue-refresh"]')!;
    refresh.focus();
    refresh.click();
    await settle();

    expect(document.activeElement).toBe(refresh);
  });
});

describe("a discovered computer reads as a type, not as a wire string", () => {
  it("names the WS-Discovery row and keeps the raw scheme in its title", async () => {
    const wsd = row({
      id: "ep:os_mount:office-pc.local:445",
      label: "office-pc",
      host: "office-pc.local",
      protocol: "os_mount",
      address: "ws-discovery:pub-computer://office-pc.local:445",
      capabilities: {
        browsable_server: false, connect_supported: false, disconnect_supported: false,
        reason: "Mount with OS; Quickthorn does not mount or register this service",
      },
    });
    const panel = mountPanel({ route: networkRoute, rows: [wsd] });
    await settle();

    const cell = panel.host.querySelector<HTMLElement>('[data-row-id="ep:os_mount:office-pc.local:445"] .catalogue__state')!;
    expect(cell.textContent).toBe("Computer");
    expect(cell.textContent).not.toContain(":");
    expect(cell.getAttribute("title")).toBe("ws-discovery:pub-computer");
  });
});


describe("catalogue rows sit in the table's own columns", () => {
  /** Class names of a row's direct cells, in order. */
  const cellClasses = (tr: Element) =>
    [...tr.children].map((cell) => `${cell.tagName}.${cell.className.split(" ")[0]}`);

  it("gives a share row exactly the three cells its header declares", async () => {
    const panel = mountPanel({ route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } });
    await settle();

    const table = panel.host.querySelector(".catalogue__table")!;
    expect(table.className).toContain("catalogue__table--shares");
    expect(cellClasses(table.querySelector("thead tr")!))
      .toEqual(["TH.catalogue__share-name", "TH.catalogue__state", "TH.catalogue__actions"]);
    const body = table.querySelector("tbody tr")!;
    expect(cellClasses(body))
      .toEqual(["TD.catalogue__share-name", "TD.catalogue__state", "TD.catalogue__actions"]);
    // Status is a sibling cell, never nested inside the name cell.
    expect(body.querySelector(".catalogue__share-name .catalogue__state")).toBeNull();
  });

  it("gives an endpoint row exactly the three cells its header declares", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();

    const table = panel.host.querySelector(".catalogue__table")!;
    expect(cellClasses(table.querySelector("thead tr")!))
      .toEqual(["TH.catalogue__name-cell", "TH.catalogue__state", "TH.catalogue__actions"]);
    expect(cellClasses(table.querySelector("tbody tr")!))
      .toEqual(["TD.catalogue__name-cell", "TD.catalogue__state", "TD.catalogue__actions"]);
  });

  it("keeps the flex and block boxes inside the cells, never on them", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();

    // A `display: flex` or `display: block` table cell leaves the table's
    // column grid, which is exactly how Status ended up under the name.
    expect(panel.host.querySelector("td.catalogue__name-cell > .catalogue__name-stack")).not.toBeNull();
    expect(panel.host.querySelector("td.catalogue__state > .net-protocols")).not.toBeNull();
  });
});


describe("N02 — the Network route's approved composition", () => {
  it("pairs the address field with Connect and puts Refresh beside nearby servers", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();
    const tools = panel.host.querySelector(".net-tools")!;
    expect(tools.querySelector('[data-testid="catalogue-connect"]')).not.toBeNull();
    expect(tools.querySelector('[data-testid="catalogue-filter"]')).not.toBeNull();
    const refresh = panel.host.querySelector('.net-group [data-testid="catalogue-refresh"]')!;
    expect(refresh.textContent).toContain("Refresh");
    expect(refresh.querySelector("svg")).not.toBeNull();
  });

  it("shows each machine once even if two discovery sources return the same endpoint", async () => {
    const panel = mountPanel({ route: networkRoute, rows: [row(), row()] });
    await settle();
    expect(panel.host.querySelectorAll("tbody tr")).toHaveLength(1);
    expect(panel.host.querySelector('[role="tablist"]')).toBeNull();
  });
});

describe("N03 — the Server route's approved composition", () => {
  const serverRoute: PaneRoute = { kind: "server", host: "atheneum.local", filter: "", cursor: null };

  it("leads with the host header block", async () => {
    const panel = mountPanel({ route: serverRoute });
    await settle();

    const host = panel.host.querySelector('[data-testid="catalogue-host"]')!;
    expect(host.querySelector(".catalogue__host-name")?.textContent).toBe("atheneum.local");
    expect(host.querySelector(".catalogue__host-tag")?.textContent).toBe("atheneum.local");
    // Refresh, Enter share… and the filter share that line.
    expect(host.querySelector('[data-testid="catalogue-share-refresh"]')).not.toBeNull();
    expect(host.querySelector('[data-testid="catalogue-manual-share"]')).not.toBeNull();
    expect(host.querySelector('[data-testid="catalogue-share-filter"]')).not.toBeNull();
    const refresh = host.querySelector('[data-testid="catalogue-share-refresh"]')!;
    expect(refresh.textContent?.trim()).toBe("");
    expect(refresh.getAttribute("aria-label")).toBe("Refresh shares");
  });

  it("gives every share row a folder glyph", async () => {
    const panel = mountPanel({ route: serverRoute });
    await settle();
    const cell = panel.host.querySelector('td.catalogue__share-name')!;
    expect(cell.querySelector('svg[data-icon="folder"]')).not.toBeNull();
    expect(cell.textContent).toContain("storage");
  });

  it("says N shares when the listing is complete", async () => {
    const panel = mountPanel({ route: serverRoute });
    await settle();
    expect(panel.host.querySelector(".catalogue__footer")?.textContent?.trim()).toBe("1 share");
  });
});


describe("NW9 — a server page lists its shares by itself", () => {
  const serverRoute: PaneRoute = { kind: "server", host: "atheneum.local", filter: "", cursor: null };
  const browses = (panel: Mounted) => panel.commands.filter((command) =>
    typeof command !== "string" && "Execute" in command && command.Execute.id === "locations.browse_shares");

  it("asks core for the shares once when the server was never listed", async () => {
    const panel = mountPanel({ route: serverRoute, neverBrowsed: true });
    await settle();
    expect(browses(panel)).toHaveLength(1);
    expect(browses(panel)[0]).toMatchObject({ Execute: { args: { host: "atheneum.local" } } });
    // A later re-read of the same never-listed answer must not ask again.
    panel.bumpRevision();
    await settle();
    expect(browses(panel)).toHaveLength(1);
  });

  it("leaves a server that was already listed alone", async () => {
    const panel = mountPanel({ route: serverRoute });
    await settle();
    expect(browses(panel)).toHaveLength(0);
  });
});

describe("N04 — the empty state's approved composition", () => {
  function emptyPanel() {
    return mountPanel({
      route: networkRoute,
      rows: [],
      discovery: { status: { state: "complete", at_ms: 1, empty: true }, observations: [], round: 3, truncated: false, completion: null },
    });
  }

  it("offers discovery, a share and a server on first use", async () => {
    const panel = emptyPanel();
    await settle();

    const empty = panel.host.querySelector('[data-testid="catalogue-empty"]')!;
    expect(empty.textContent).toContain("Open a network folder");
    expect(empty.querySelectorAll("button")).toHaveLength(3);
    expect(empty.querySelector('[data-testid="catalogue-refresh"]')).not.toBeNull();
    expect(empty.textContent).toContain("shared folder address");
    expect(empty.textContent).toContain("server address");
  });

  it("counts servers in the footer once a round has completed", async () => {
    const panel = emptyPanel();
    await settle();
    expect(panel.host.querySelector(".net-count")?.textContent?.trim())
      .toBe("Discovery complete · 0 servers");
  });
});

describe("N05 — the partial notice's approved composition", () => {
  it("puts Details and Retry in one attention bar", async () => {
    const panel = mountPanel({
      route: networkRoute,
      discovery: {
        status: { state: "partial", at_ms: 2, errors: [{ service_type: "ws-discovery", reason: "probe refused" }] },
        observations: [], round: 4, truncated: false, completion: null,
      },
    });
    await settle();

    const bars = panel.host.querySelectorAll(".catalogue__notice");
    expect(bars).toHaveLength(1);
    const bar = bars[0]!;
    expect(bar.textContent).toContain("Some discovery methods are unavailable.");
    expect(bar.querySelector('[data-testid="catalogue-partial-details"]')).not.toBeNull();
    expect(bar.querySelector('[data-testid="catalogue-partial-retry"]')).not.toBeNull();

    bar.querySelector<HTMLElement>('[data-testid="catalogue-partial-retry"]')!.click();
    await settle();
    expect(panel.commands).toContainEqual({
      Execute: { id: "locations.refresh_discovery", args: { subscriber: expect.any(Number) } },
    });
  });
});

describe("N17 — an unsupported row explains itself where it stands", () => {
  const webdav = row({
    id: "ep:external:files.example.test:443",
    label: "files.example.test",
    protocol: "external",
    address: "webdav://files.example.test:443",
    capabilities: {
      browsable_server: false, connect_supported: false, disconnect_supported: false,
      reason: "Use external client; Quickthorn does not open this service",
    },
  });

  it("shows the capability panel as soon as the cursor lands on the row", async () => {
    const panel = mountPanel({ route: networkRoute, rows: [webdav] });
    await settle();

    const target = panel.host.querySelector<HTMLElement>(`[data-row-id="${webdav.id}"]`)!;
    target.dispatchEvent(new FocusEvent("focus", { bubbles: true }));
    await settle();

    const detail = panel.host.querySelector('[data-testid="catalogue-detail"]')!;
    expect(detail).not.toBeNull();
    expect(detail.querySelector(".catalogue__detail-title")?.textContent).toBe("WebDAV is not supported in Quickthorn");
    expect(detail.querySelector(".catalogue__detail-label")?.textContent).toBe("Endpoint");
    expect(detail.textContent).toContain("Use external client; Quickthorn does not open this service");
    expect(detail.querySelector('[data-testid="catalogue-copy-address"]')).not.toBeNull();
  });

  it("stays quiet for a row Quickthorn can actually reach", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();
    panel.host.querySelector<HTMLElement>('[data-row-id="ep:smb:atheneum.local"]')!
      .dispatchEvent(new FocusEvent("focus", { bubbles: true }));
    await settle();
    expect(panel.host.querySelector('[data-testid="catalogue-detail"]')).toBeNull();
  });
});

describe("N22 — a failed enumeration shows one attention bar", () => {
  it("does not stack the Network route's discovery notice onto the Server route", async () => {
    const panel = mountPanel({
      route: { kind: "server", host: "atheneum.local", filter: "", cursor: null },
      // A partial discovery round is a Network-route fact; the Server route
      // must show only its own browse failure.
      discovery: {
        status: { state: "partial", at_ms: 2, errors: [{ service_type: "ws-discovery", reason: "probe refused" }] },
        observations: [], round: 4, truncated: false, completion: null,
      },
      browseError: "Could not list all shares. Sign-in was cancelled.",
    });
    await settle();

    const bars = panel.host.querySelectorAll(".catalogue__notice");
    expect(bars).toHaveLength(1);
    expect(bars[0]!.textContent).toContain("Could not list all shares. Sign-in was cancelled.");
    expect(bars[0]!.querySelector('[data-testid="catalogue-share-retry"]')).not.toBeNull();
    // Retry and manual entry sit together in the bar, as the reference draws.
    expect(bars[0]!.querySelector('[data-testid="catalogue-error-manual-share"]')).not.toBeNull();
    expect(panel.host.querySelector(".catalogue__known-heading")?.textContent).toBe("Known shares");
    expect(panel.host.textContent).toContain("These are previously known locations, not a complete server listing.");
  });
});


describe("the approved row and host composition", () => {
  it("gives every endpoint row its provider glyph in the Name cell", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();
    const cell = panel.host.querySelector("td.catalogue__name-cell")!;
    expect(cell.querySelector('svg[data-icon="server"]')).not.toBeNull();
    expect(cell.textContent).toContain("atheneum.local");
  });

  it("labels nearby protocols and saved status in their own accessible tables", async () => {
    const panel = mountPanel({ route: networkRoute, rows: [row(), row({ id: "saved", observation: "not_observed", saved_nicknames: ["Work"] })] });
    await settle();
    expect(Array.from(panel.host.querySelectorAll("th.catalogue__state"), cell => cell.textContent))
      .toEqual(["Status", "Protocol"]);
  });

  it("shows the server label with its host underneath", async () => {
    const panel = mountPanel({ route: { kind: "server", host: "atheneum.local", filter: "", cursor: null } });
    await settle();
    const host = panel.host.querySelector('[data-testid="catalogue-host"]')!;
    expect(host.querySelector(".catalogue__host-name")?.textContent).toBe("atheneum.local");
    expect(host.querySelector(".catalogue__host-tag")?.textContent).toBe("atheneum.local");
    expect(host.querySelector(".catalogue__host-kind")).toBeNull();
  });
});


describe("primary actions are filled and carry their glyph", () => {
  it("fills Connect to server… in the empty state", async () => {
    const panel = mountPanel({
      route: networkRoute,
      rows: [],
      discovery: { status: { state: "complete", at_ms: 1, empty: true }, observations: [], round: 3, truncated: false, completion: null },
    });
    await settle();

    const connect = panel.host.querySelector('[data-testid="catalogue-connect"]')!;
    expect(connect.className).toContain("net-primary");
    expect(connect.querySelector('svg[data-icon="plus"]')).not.toBeNull();
    expect(panel.host.querySelectorAll('[data-testid="catalogue-connect"]')).toHaveLength(1);
  });

  it("fills Copy address in the capability panel", async () => {
    const webdav = row({
      id: "ep:external:files.example.test:443",
      protocol: "external",
      address: "webdav://files.example.test:443",
      capabilities: {
        browsable_server: false, connect_supported: false, disconnect_supported: false,
        reason: "Use external client; Quickthorn does not open this service",
      },
    });
    const panel = mountPanel({ route: networkRoute, rows: [webdav] });
    await settle();
    panel.host.querySelector<HTMLElement>(`[data-row-id="${webdav.id}"]`)!
      .dispatchEvent(new FocusEvent("focus", { bubbles: true }));
    await settle();

    const copy = panel.host.querySelector('[data-testid="catalogue-copy-address"]')!;
    expect(copy.className).toContain("catalogue__tool--primary");
    expect(copy.querySelector("svg")).not.toBeNull();
  });
});

describe("network list visual parity", () => {
  it("keeps status text on saved rows and shows the protocol beside nearby machines", async () => {
    const panel = mountPanel({ route: networkRoute, rows: [row(), row({ id: "saved", observation: "not_observed", saved_nicknames: ["Work"] })] });
    await settle();
    expect(panel.host.querySelector(".net-state")?.textContent?.trim()).toBe("Not connected");
    expect(panel.host.querySelector(".net-protocols")?.textContent).toContain("SMB");
  });
});

describe("network and share action popup clipping", () => {
  it.each([networkRoute, { kind: "server", host: "atheneum.local", filter: "", cursor: null } as PaneRoute])("opens outside the table and restores row focus on Escape (%s)", async (route) => {
    const panel = mountPanel({ route });
    await settle();
    const trigger = panel.host.querySelector<HTMLButtonElement>(".catalogue__menu-trigger")!;
    const row = trigger.closest("tr");
    trigger.click();
    await settle();
    const menu = document.querySelector<HTMLElement>('[role="menu"]');
    expect(menu).not.toBeNull();
    expect(panel.host.contains(menu)).toBe(false);
    menu!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await new Promise((resolve) => requestAnimationFrame(resolve));
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(row);
  });
});

describe("row menu keyboard ownership", () => {
  it("uses arrows and Enter for the menu action without activating the endpoint", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();
    panel.host.querySelector<HTMLButtonElement>(".catalogue__menu-trigger")!.click();
    await settle();
    const menu = document.querySelector<HTMLElement>('[role="menu"]')!;
    menu.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    await settle();
    menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await settle();
    expect(panel.host.querySelector('[data-testid="catalogue-detail"]')).not.toBeNull();
    expect(panel.commands).toEqual([]);
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });
});

describe("keyboard activation of the Actions button", () => {
  it("leaves Enter to the button instead of opening the endpoint", async () => {
    const panel = mountPanel({ route: networkRoute });
    await settle();
    const trigger = panel.host.querySelector<HTMLButtonElement>(".catalogue__menu-trigger")!;
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    trigger.dispatchEvent(event);
    await settle();
    expect(event.defaultPrevented).toBe(false);
    expect(panel.commands).toEqual([]);
  });
});

describe("direct SMB server sign-in", () => {
  it("promotes Sign in… on permission errors and automatically re-browses shares after authenticating", async () => {
    const signedInHosts: string[] = [];
    const panel = mountPanel({
      route: { kind: "server", host: "atheneum.local", filter: "", cursor: null },
      browseError: "The OS denied permission to this share operation",
      signInServer: async (host) => {
        signedInHosts.push(host);
        return "authenticated";
      },
    });
    await settle();

    const errorSignIn = panel.host.querySelector<HTMLButtonElement>('[data-testid="catalogue-error-signin"]')!;
    expect(errorSignIn).not.toBeNull();
    expect(errorSignIn.classList.contains("catalogue__tool--primary")).toBe(true);
    expect(panel.host.querySelector('[data-testid="catalogue-server-signin"]')).not.toBeNull();

    errorSignIn.click();
    await settle();

    expect(signedInHosts).toEqual(["atheneum.local"]);
    expect(
      panel.commands.some(
        (command) =>
          typeof command !== "string" &&
          "Execute" in command &&
          command.Execute.id === "locations.browse_shares",
      ),
    ).toBe(true);
  });

  it("stays quiet when the user cancels the OS sign-in dialog", async () => {
    const panel = mountPanel({
      route: { kind: "server", host: "atheneum.local", filter: "", cursor: null },
      signInServer: async () => "cancelled",
    });
    await settle();

    panel.host.querySelector<HTMLButtonElement>('[data-testid="catalogue-server-signin"]')!.click();
    await settle();

    expect(panel.host.querySelector(".catalogue__error")).toBeNull();
    expect(panel.commands).toEqual([]);
  });
});
