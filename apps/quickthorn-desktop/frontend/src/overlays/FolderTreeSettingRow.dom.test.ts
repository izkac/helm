/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import type { Command } from "../generated/api";
import { searchSettings } from "./settingsSearch";

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

it("finds the Appearance control by its label, setting name and synonyms", () => {
  for (const term of ["tree", "sidebar", "navigation pane", "directory tree", "ui.folder_tree"]) {
    expect(searchSettings(term)).toContainEqual(expect.objectContaining({
      id: "ui.folder_tree", section: "appearance", label: "Folder tree",
    }));
  }
});

it("previews the choices, writes a typed setting, and resets to Off", async () => {
  const component = "./FolderTreeSettingRow";
  const { FolderTreeSettingRow } = await import(component) as typeof import("./FolderTreeSettingRow");
  const dispatch = vi.fn<(command: Command) => Promise<null>>().mockResolvedValue(null);
  const confirmed = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(FolderTreeSettingRow, {
    value: "shared", dispatch, onSaved: confirmed,
  }), host);

  const layout = () => host.querySelector('[data-testid="folder-tree-layout-preview"]');
  const trees = () => layout()?.querySelectorAll(".folder-tree-layout__tree").length;
  expect(trees()).toBe(1);
  expect(host.querySelector('input[value="shared"]:checked')).not.toBeNull();
  host.querySelector<HTMLInputElement>('input[value="per_pane"]')!.click();
  await vi.waitFor(() => {
    expect(confirmed).toHaveBeenLastCalledWith("per_pane");
    expect(trees()).toBe(2);
  });
  expect(dispatch).toHaveBeenLastCalledWith({ SetFolderTreeLayout: { layout: "per_pane" } });
  host.querySelector<HTMLButtonElement>('[aria-label="Reset Folder tree to default"]')!.click();
  await vi.waitFor(() => {
    expect(confirmed).toHaveBeenLastCalledWith("off");
    expect(trees()).toBe(0);
    expect(host.querySelector('input[value="off"]:checked')).not.toBeNull();
  });
  expect(dispatch).toHaveBeenLastCalledWith({ SetFolderTreeLayout: { layout: "off" } });

  dispatch.mockRejectedValueOnce(new Error("Settings file is read-only"));
  host.querySelector<HTMLInputElement>('input[value="shared"]')!.click();
  await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain("read-only"));
  expect(trees()).toBe(1);
  expect(confirmed).toHaveBeenCalledTimes(2);
});
