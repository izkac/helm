/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { EditSessionSnapshot } from "../generated/api";

const { query, onEditSessionsChanged, execute } = vi.hoisted(() => ({
  query: vi.fn(), onEditSessionsChanged: vi.fn(), execute: vi.fn(),
}));
vi.mock("../api", () => ({ query }));
vi.mock("../events", () => ({ onEditSessionsChanged }));
vi.mock("../coreCommandGateway", () => ({ execute }));

let dispose: (() => void) | undefined;
let sessions: EditSessionSnapshot[];
let changed: (generation: number) => void;
const unlisten = vi.fn();

beforeEach(() => {
  sessions = [];
  query.mockReset().mockImplementation(async () => ({ EditSessions: sessions }));
  execute.mockReset().mockResolvedValue(null);
  onEditSessionsChanged.mockReset().mockImplementation(async (callback: typeof changed) => {
    changed = callback;
    return unlisten;
  });
  unlisten.mockClear();
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

async function mount() {
  const { EditSessionsChrome } = await import("./EditSessionsChrome");
  HTMLDialogElement.prototype.showModal ??= function () { this.open = true; };
  HTMLDialogElement.prototype.close ??= function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
  const host = document.createElement("main");
  document.body.append(host);
  dispose = render(() => createComponent(EditSessionsChrome, {}), host);
  const indicator = () => host.querySelector<HTMLButtonElement>('[data-testid="edit-session-status"]');
  const dialog = () => host.querySelector("dialog");
  const open = async () => {
    await vi.waitFor(() => expect(indicator()).not.toBeNull());
    indicator()!.click();
    expect(dialog()?.open).toBe(true);
  };
  const button = (text: string) => Array.from(dialog()!.querySelectorAll("button"))
    .find(el => el.textContent?.trim() === text)!;
  return { indicator, dialog, button, open };
}

function row(state: EditSessionSnapshot["state"], fields: Partial<EditSessionSnapshot> = {}): EditSessionSnapshot {
  return { id: state, state, dirty: state !== "clean", conflict: state === "conflict", temp_path: "local/test.txt", ...fields };
}

it("surfaces recovered copies on startup without waiting for an event", async () => {
  sessions = [row("recovered_dirty")];
  const ui = await mount();
  await ui.open();
  expect(query).toHaveBeenCalledWith("EditSessions");
  expect(ui.indicator()?.textContent).toContain("Recovered");
  expect(ui.dialog()?.textContent).toContain("local/test.txt");
  dispose?.();
  dispose = undefined;
  expect(unlisten).toHaveBeenCalledOnce();
});

it("refreshes on invalidation and forces a conflict overwrite only via the named button", async () => {
  const ui = await mount();
  expect(ui.indicator()).toBeNull();
  sessions = [row("conflict", { source_path: "sftp://server/test.txt", last_error: "Source changed" })];
  changed(1);
  await ui.open();
  expect(ui.dialog()?.textContent).toContain("sftp://server/test.txt");
  expect(ui.dialog()?.textContent).toContain("Source changed");
  expect(execute).not.toHaveBeenCalled();
  ui.button("Keep local copy").click();
  await vi.waitFor(() => expect(ui.dialog()).toBeNull());
  expect(execute).not.toHaveBeenCalled();
  await ui.open();
  ui.button("Overwrite remote").click();
  expect(execute).toHaveBeenCalledExactlyOnceWith("edit_session.sync", { id: "conflict", force: true });
});

it("offers safe upload, discard, and close actions for the appropriate sessions", async () => {
  sessions = [row("modified_pending_sync"), row("clean")];
  const ui = await mount();
  await ui.open();
  ui.button("Upload / Re-pack changes").click();
  await vi.waitFor(() => expect(ui.button("Discard local changes").disabled).toBe(false));
  ui.button("Discard local changes").click();
  await vi.waitFor(() => expect(ui.button("Close session").disabled).toBe(false));
  ui.button("Close session").click();
  expect(execute.mock.calls).toEqual([
    ["edit_session.sync", { id: "modified_pending_sync", force: false }],
    ["edit_session.discard", { id: "modified_pending_sync" }],
    ["edit_session.close", { id: "clean", force: false }],
  ]);
  ui.dialog()?.dispatchEvent(new Event("cancel", { cancelable: true }));
  await vi.waitFor(() => expect(ui.dialog()).toBeNull());
});

it("does not let an older startup result replace a newer snapshot", async () => {
  let settle: (result: { EditSessions: EditSessionSnapshot[] }) => void = () => undefined;
  query.mockImplementationOnce(() => new Promise(resolve => { settle = resolve; }));
  const ui = await mount();
  await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(1));
  sessions = [row("conflict")];
  changed(1);
  await vi.waitFor(() => expect(ui.indicator()?.textContent).toContain("Conflict"));
  settle({ EditSessions: [] });
  await Promise.resolve();
  expect(ui.indicator()?.textContent).toContain("Conflict");
});
