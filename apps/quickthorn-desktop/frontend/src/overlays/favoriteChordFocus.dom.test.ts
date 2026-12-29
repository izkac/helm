/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import type { FolderOpenResult, WorkspaceSnapshot } from "../generated/api";
import { finishFavoriteChordOpen } from "./favoriteChordCompletion";

const receipt: FolderOpenResult = { intent: "captured-open", status: "opened", tab: 27 };
const workspace: WorkspaceSnapshot = {
  active_side: "right",
  left: { side: "left", active_tab: 3, tabs: [{ tab: 3, route: { kind: "file", path: "/left" } }] },
  right: { side: "right", active_tab: 27, tabs: [{ tab: 27, route: { kind: "file", path: "/opened" } }] },
};
afterEach(() => document.body.replaceChildren());
it("retains a newer non-dialog menu's keyboard focus when the original folder refresh lands", async () => {
  let finish!: (snapshot: WorkspaceSnapshot) => void;
  const refresh = new Promise<WorkspaceSnapshot>(resolve => { finish = resolve; });
  const rows = document.createElement("div"); rows.tabIndex = -1; document.body.append(rows);
  const focus = vi.fn(() => rows.focus());
  const completion = finishFavoriteChordOpen(receipt, { refresh: () => refresh, focus,
    overlayOwnsFocus: () => document.querySelector('[role="menu"]') !== null });
  const menu = document.createElement("div"); menu.role = "menu";
  const item = document.createElement("button"); menu.append(item); document.body.append(menu); item.focus();
  finish(workspace); await completion;
  expect(document.activeElement).toBe(item); expect(focus).not.toHaveBeenCalled();
});
it("respects the shell overlay owner during a modal handoff without an open dialog", async () => {
  const focus = vi.fn();
  await finishFavoriteChordOpen(receipt, { refresh: () => workspace, focus, overlayOwnsFocus: () => true });
  expect(focus).not.toHaveBeenCalled();
});
it("focuses only the active pane containing the actual terminal receipt tab", async () => {
  const focus = vi.fn(); const shell = { refresh: () => workspace, focus, overlayOwnsFocus: () => false };
  await finishFavoriteChordOpen(receipt, shell); expect(focus).toHaveBeenCalledExactlyOnceWith("right");
  focus.mockClear(); await finishFavoriteChordOpen({ ...receipt, tab: 99 }, shell); expect(focus).not.toHaveBeenCalled();
});
it("preserves an actual open dialog even if the shell flag has not updated yet", async () => {
  const dialog = document.createElement("dialog"); dialog.open = true; document.body.append(dialog);
  const focus = vi.fn();
  await finishFavoriteChordOpen(receipt, { refresh: () => workspace, focus, overlayOwnsFocus: () => false });
  expect(focus).not.toHaveBeenCalled();
});
