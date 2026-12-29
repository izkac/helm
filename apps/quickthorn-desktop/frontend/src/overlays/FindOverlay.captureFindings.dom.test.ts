/** @vitest-environment jsdom */
/**
 * workspace-find-redesign — defects found by the 5.3 visual captures
 * (`design/workspace-refresh/evidence/workspace-find-redesign/visual/
 * comparison.md` §3), each reproduced over the real dialog and controller.
 */
import { afterEach, describe, expect, it } from "vitest";

import { CoreError } from "../coreError";
import type { ApiError, RemoteRouteIdentity } from "../generated/api";
import { findViewState } from "./find";
import {
  byTestId,
  clickTestId,
  maybeTestId,
  mountFind,
  settle,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

afterEach(() => unmountAll());

describe("finding 6: footer separator before the folder being listed", () => {
  it("keeps the space before ' · <folder>' unbreakable, since a flex item drops a leading space", async () => {
    const root = "/search";
    mountFind({ hits: [{ path: `${root}/a.txt` }], roots: [root], complete: false, activePanePath: root });
    await settle();
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");

    const dir = byTestId("find-footer").querySelector(".find-overlay__footer-dir");
    expect(dir, "the running search names its folder").not.toBeNull();
    expect(dir!.textContent).toBe(` · ${root}`);
  });
});

describe("finding 9: a refused Search never relabels a failed session", () => {
  const failure = { kind: "Vfs", reason: "path not found: /gone", target: "/gone", action: null } as ApiError;

  async function failedThenRefused(refusal: CoreError) {
    let attempts = 0;
    const mounted = mountFind({
      hits: [],
      outcome: "failed",
      failure,
      coverage: { complete: false, roots: [{ state: "failed" }] },
      activePanePath: "/search",
      refuse: () => (++attempts > 1 ? refusal : null),
    });
    await settle();
    await typeInto("find-name-input", "txt");
    await clickTestId("find-start");
    const failedFooter = byTestId("find-footer").textContent?.trim();
    expect(failedFooter, "the first search failed").toBe(`Failed: ${failure.reason}`);

    await typeInto("find-name-input", "other");
    await clickTestId("find-start");
    expect(mounted.backend.starts(), "the second Search reached core and was refused").toHaveLength(2);
    return { ...mounted, failedFooter };
  }

  function expectStillFailed(controller: ReturnType<typeof mountFind>["controller"], failedFooter: string | undefined) {
    expect(byTestId("find-footer").textContent?.trim()).toBe(failedFooter);
    expect(findViewState(controller.snapshot()), "the session's own outcome decides").toBe("failed");
    const error = byTestId("find-error");
    expect(error.textContent).toContain(`Search failed: ${failure.reason}`);
    expect(maybeTestId("find-retry"), "Retry stays offered").not.toBeNull();
    expect(maybeTestId("find-coverage"), "the failure is not restated as a coverage gap").toBeNull();
  }

  it("keeps Failed, its cause and Retry after a criterion is refused", async () => {
    const refusal = new CoreError({
      kind: { InvalidFindCriteria: { field: "name", problem: { kind: "invalid_value" } } },
      reason: "this name pattern is refused",
      target: null,
      action: null,
    } as ApiError);
    const { controller, failedFooter } = await failedThenRefused(refusal);
    expectStillFailed(controller, failedFooter);
    expect(byTestId("find-name-error").textContent, "the refusal is on its field").toContain(
      "this name pattern is refused",
    );
  });

  it("keeps Failed after a refusal that names no field, and still shows that refusal", async () => {
    const refusal = new CoreError({
      kind: "Vfs",
      reason: "core is busy",
      target: null,
      action: null,
    } as ApiError);
    const { controller, failedFooter } = await failedThenRefused(refusal);
    expectStillFailed(controller, failedFooter);
    expect(byTestId("find-error").textContent).toContain("core is busy");
  });
});

/** The capture's seeded remote folder: SMB share `design` on nas.local, folder `brand`. */
const SMB: Extract<RemoteRouteIdentity, { protocol: "smb" }> = {
  protocol: "smb",
  host: "nas.local",
  share: "design",
  relative_path: "brand",
};
const SMB_PATH = "/net/nas.local/design/brand";

/** Custom scope with the other pane's remote folder as the only listed root. */
async function remoteListed(options: Partial<Parameters<typeof mountFind>[0]> = {}) {
  const mounted = mountFind({
    hits: [{ path: "/search/a.txt" }],
    activePanePath: "/search",
    panes: { active: { path: "/search" }, other: { path: SMB_PATH, remote: SMB } },
    ...options,
  });
  await settle();
  const scope = byTestId<HTMLSelectElement>("find-scope");
  scope.value = "custom";
  scope.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  await clickTestId("find-root-add-other");
  // Custom starts from the pane's own folder: keep only the remote one.
  const listedRows = () => [...document.querySelectorAll<HTMLElement>('[data-testid="find-loaded-roots"] > li')];
  listedRows()[0]!.querySelector<HTMLElement>('[data-testid="find-root-remove"]')!.click();
  await settle();
  const rows = listedRows();
  expect(rows.map((row) => row.dataset.path)).toEqual([SMB_PATH]);
  return { ...mounted, row: rows[0]! };
}

describe("finding 7: a remote folder's label keeps its trailing folder", () => {
  it("leads with the folder, lets the protocol and endpoint give way, and carries the full label as its tooltip", async () => {
    const { row } = await remoteListed();
    const label = row.querySelector<HTMLElement>(".find-overlay__loaded-path")!;
    const name = label.querySelector(".find-overlay__loaded-name");
    const parent = label.querySelector(".find-overlay__loaded-parent");
    expect(name?.textContent, "the folder FIND.md leads with").toBe(SMB.relative_path);
    expect(parent?.textContent, "the part that truncates").toBe(`SMB · ${SMB.host} · ${SMB.share}`);
    expect(label.firstElementChild, "the folder comes first").toBe(name);
    expect(label.title).toBe(`SMB · ${SMB.host} · ${SMB.share} · ${SMB.relative_path}`);
  });
});

describe("finding 8: an unavailable remote folder refused by core", () => {
  /** Exactly what core sends: `CoreError::InvalidFindCriteria`'s Display as the reason. */
  const coreRefusal = new CoreError({
    kind: { InvalidFindCriteria: { field: "roots[0].remote", problem: { kind: "invalid_value" } } },
    reason: "invalid find criterion `roots[0].remote`: this path no longer names that remote location",
    target: null,
    action: null,
  } as ApiError);

  it("says so in plain words on the folder's row, never in wire notation", async () => {
    const { row, backend } = await remoteListed({ refuse: () => coreRefusal });
    await typeInto("find-name-input", "*.png");
    await clickTestId("find-start");
    expect(backend.starts(), "core was asked and refused").toHaveLength(1);

    const message = row.querySelector('[data-testid="find-root-row-error"]')?.textContent ?? "";
    expect(message).not.toBe("");
    expect(message).not.toMatch(/roots\[|`|\.remote|invalid find criterion/);
    expect(message.toLowerCase()).toContain("reconnect");
  });

  it("does not leave the footer and results saying nothing happened", async () => {
    await remoteListed({ refuse: () => coreRefusal });
    await typeInto("find-name-input", "*.png");
    await clickTestId("find-start");

    const footer = byTestId("find-footer").textContent?.trim() ?? "";
    expect(footer, "the refused Search did not leave the dialog Ready").not.toBe("Ready");
    expect(footer).toMatch(/not started/i);
    const state = byTestId("find-state-ready").textContent ?? "";
    expect(state).toMatch(/not started/i);
    expect(state, "not the first-run invitation").not.toContain("Enter a file name or text and press Enter.");
  });
});

describe("finding 14: multi-root rows and a failed search folder", () => {
  it("labels a hit at a search folder's root with that folder, and names the folder that failed", async () => {
    const roots = ["/hf/proj/docs", "/hf/extra", "/hf/no-such-folder"];
    const hits = [
      { path: `${roots[0]}/guide.txt` },
      { path: `${roots[1]}/other.txt` },
      { path: `${roots[1]}/nested/deep2.txt` },
    ];
    mountFind({
      hits,
      roots,
      activePanePath: "/hf/proj",
      coverage: { complete: false, roots: [{ state: "complete" }, { state: "complete" }, { state: "failed" }] },
    });
    await settle();
    await typeInto("find-name-input", "*.txt");
    await clickTestId("find-start");

    const locations = [...byTestId("find-results").querySelectorAll('[role="option"]')].map(
      (row) => row.querySelector(".find-overlay__hit-location")?.textContent,
    );
    // Discriminating: two different roots, so "." could not tell them apart.
    expect(locations).toEqual(["docs", "extra", "nested"]);

    const coverage = byTestId("find-coverage").textContent ?? "";
    expect(coverage).toContain("1 search folder failed");
    expect(coverage, "the failed folder is named").toContain("no-such-folder");
    expect(coverage, "not the folders that were searched").not.toMatch(/docs|extra/);
  });
});
