/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { CoreError } from "./coreError";
import { confirmDeleteReasonText, confirmDeleteTargetText } from "./keys/confirmDelete";
import { buildFindStartArgs, defaultFindForm, rootLabel, rootLabelParts, submittedLocations } from "./overlays/find";
import { folderDisplayPath } from "./overlays/folderPicker";
import { pairDestinations } from "./overlays/places";
import { paneRouteLabel } from "./paneRoutes";
import { findResultsHeading } from "./panel/FindResultsStrip";
import { undoPresentation } from "./queue/activityRow";
import { formatConflictBody } from "./queue/conflict";
import { routeDestination } from "./queue/routeDestination";
import { crumbLabel, pathHost } from "./nativePath";

/**
 * UX-21: on Windows every path a person reads is native (`C:\Users\me`),
 * never the logical VPath (`/C/Users/me`) core uses as identity. The
 * webview's user agent says "Windows NT"; this file pretends to be one.
 */
const WINDOWS_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/131.0";
beforeAll(() => {
  Object.defineProperty(navigator, "userAgent", { value: WINDOWS_UA, configurable: true });
});
afterAll(() => {
  delete (navigator as { userAgent?: string }).userAgent;
});

const LEAK = /\/[A-Z]\//;
const P = "/C/Users/me/Work";

describe("native Windows paths on user-visible surfaces (UX-21)", () => {
  it("detects the Windows webview", () => {
    expect(pathHost()).toBe("windows");
  });

  it("tabs, directory History, Undo, Delete, conflicts, job History and errors read natively", () => {
    const shown = [
      paneRouteLabel({ kind: "file", path: P }),
      paneRouteLabel({ kind: "unavailable", path: P } as never),
      routeDestination({ route: { Transfer: { destination: P, sources: { count: 1, representative: "a" } } } } as never),
      confirmDeleteTargetText(`${P}/a.txt, ${P}/b.txt`),
      confirmDeleteReasonText("file.trash", `${P}/big cannot go to the Recycle Bin and would be deleted permanently`) ?? "",
      formatConflictBody({ source: "/D/in/a.txt", target: `${P}/a.txt`, existing_is_dir: false } as never),
      undoPresentation({ state: "Unavailable", source_job_id: 1, operation_label: "move", disabled_reason: `${P}/a.txt changed since the move` }).explanation,
      new CoreError({ kind: "Vfs", reason: `access denied: ${P}`, target: P, action: null } as never).message,
    ];
    for (const text of shown) expect(text, text).not.toMatch(LEAK);
    expect(shown[0]).toBe("C:\\Users\\me\\Work");
  });

  it("Find, Favorites and the breadcrumb drive read natively", () => {
    const query = { root: P, roots: [{ path: { text: P } }, { path: { text: "/D/data" } }] } as never;
    const shown = [
      ...submittedLocations(query).map((location) => location.path),
      rootLabel({ path: P }),
      rootLabelParts({ path: P }).parent,
      findResultsHeading({ pattern: "*.txt", root: P }),
      folderDisplayPath(P),
      folderDisplayPath(`${P}/a/very/long/folder/name/that/keeps/going/and/going/until/it/is/shortened`),
      pairDestinations({ left: { path: P }, right: { path: "/D/data" } } as never, false),
      crumbLabel({ label: "C", target: "/C" }),
    ];
    for (const text of shown) expect(text, text).not.toMatch(LEAK);
    expect(crumbLabel({ label: "C", target: "/C" })).toBe("C:");
  });

  it("Find sends the native Search in folder back to core as a logical path (native check 2026-11-21)", () => {
    // The default Search in is the active pane's folder, shown natively; it
    // used to go to core as "C:\Users\..." and every default search failed
    // with "path must be absolute (start with '/')".
    const built = buildFindStartArgs({ ...defaultFindForm("C:\\Users\\me\\Work"), name: "hit_" });
    expect("args" in built && built.args.root).toBe(P);
  });

  /**
   * The JSX surfaces render through the same formatter; a component that
   * stops importing it would show `/C/` again. Each file named in the audit
   * must still reach `nativePath`.
   */
  it("every audited path surface routes through the formatter", () => {
    const surfaces = [
      "keys/TransferRequestDialog.tsx", "transferRequest.ts", "queue/CollisionComparison.tsx",
      "queue/FailureQuestion.tsx", "keys/confirmDelete.ts", "paneRoutes.ts", "queue/routeDestination.ts",
      "overlays/ViewerOverlay.tsx", "overlays/QuickViewPane.tsx", "overlays/FindOverlay.tsx",
      "overlays/find.ts", "overlays/HotlistOverlay.tsx", "overlays/FavoritesManagerOverlay.tsx",
      "overlays/FavoritesQuickMenu.tsx", "overlays/locationsSwitcher.ts", "main.tsx", "queue/activityRow.ts",
      "queue/JobPanel.tsx", "queue/HistoryTab.tsx", "queue/historyRow.ts", "queue/TransferDetails.tsx", "panel/FilePanel.tsx", "panel/FindResultsStrip.tsx",
      "panel/FedHitName.tsx", "coreError.ts",
    ];
    const missing = surfaces.filter((file) => !/from "(?:\.\.?\/)+nativePath"/.test(readFileSync(join(__dirname, file), "utf8")));
    expect(missing).toEqual([]);
  });
});
