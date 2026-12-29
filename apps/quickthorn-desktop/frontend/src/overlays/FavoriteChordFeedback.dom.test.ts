/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
import type { FolderOpenContext } from "../generated/api";
import type { FavoritesManagerOverlayProps } from "./FavoritesManagerOverlay";
import type { AddNetworkLocationOverlayProps } from "./AddNetworkLocationOverlay";
const handoff = vi.hoisted(() => ({ manager: null as FavoritesManagerOverlayProps | null, connection: null as AddNetworkLocationOverlayProps | null, query: vi.fn() }));
vi.mock("../api", () => ({ query: (...args: unknown[]) => handoff.query(...args) }));
vi.mock("./FavoritesManagerOverlay", () => ({ FavoritesManagerOverlay: (props: FavoritesManagerOverlayProps) => {
  handoff.manager = props; return document.createElement("dialog");
} }));
vi.mock("./AddNetworkLocationOverlay", () => ({ AddNetworkLocationOverlay: (props: AddNetworkLocationOverlayProps) => {
  handoff.connection = props; return document.createElement("dialog");
} }));
import { FavoriteChordFeedback, type FavoriteChordFailure } from "./FavoriteChordFeedback";
const context: FolderOpenContext = { source: { pane: "right", tab: 27, route_generation: 4 }, other: { pane: "left", tab: 3, route_generation: 12 } };
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); handoff.manager = null; handoff.connection = null; handoff.query.mockReset(); document.body.replaceChildren(); });
it("offers existing repair UI for the exact typed target and retains its original capture while other failures arrive", () => {
  const first: FavoriteChordFailure = { error: new CoreError({ kind: { FavoriteValidation: { field: "target" } },
    reason: "Repair target", target: "exact-first", action: "Edit favorite" }), args: { id: "exact-first", context } };
  let update!: (failure: FavoriteChordFailure) => void;
  dispose = render(() => { const [failure, setFailure] = createSignal(first); update = setFailure;
    return createComponent(FavoriteChordFeedback, { get failure() { return failure(); }, onRegistryChange: vi.fn(), onRepaired: vi.fn() });
  }, document.body);
  const action = document.querySelector<HTMLButtonElement>('[data-testid="favorite-chord-repair"]');
  expect(action?.textContent).toBe("Repair favorite…"); action!.click();
  update({ error: first.error, args: { id: "newer-target", context: { source: context.other, other: context.source } } });
  expect(handoff.manager?.initialId).toBe(first.args.id);
  expect(handoff.manager?.context).toBe(context);
});
it("shows no repair or picker fallback for a missing target even when its action mentions Favorites", () => {
  dispose = render(() => createComponent(FavoriteChordFeedback, {
    failure: { error: new CoreError({ kind: "FavoriteNotFound", reason: "Removed", target: "gone", action: "Open Favorites" }),
      args: { id: "gone", context } }, onRegistryChange: vi.fn(), onRepaired: vi.fn(),
  }), document.body);
  expect(document.querySelector("button, dialog")).toBeNull();
  expect(handoff.manager).toBeNull();
});
it("repairs an ID-only binding without inventing a new folder context", () => {
  dispose = render(() => createComponent(FavoriteChordFeedback, {
    failure: { error: new CoreError({ kind: { FavoriteValidation: { field: "target" } }, reason: "Needs repair", target: "bound-id" }),
      args: { id: "bound-id" } }, onRegistryChange: vi.fn(), onRepaired: vi.fn(),
  }), document.body);
  const action = document.querySelector<HTMLButtonElement>('[data-testid="favorite-chord-repair"]');
  expect(action).not.toBeNull(); action!.click();
  expect(handoff.manager?.initialId).toBe("bound-id"); expect(handoff.manager?.context).toBeUndefined();
});
it("joins the actual pending connection attempt without admitting another folder open", async () => {
  handoff.query.mockResolvedValueOnce({ ConnectionAttempt: { attempt: 61, endpoint: {
    kind: "sftp", host: "original.invalid", port: 22, username: "me", remote_root: "/original",
  } } });
  const progress = { result: { intent: "original-folder-intent", status: "pending" as const, tab: 27, connection_attempt: 61 }, args: { id: "bound-id" } };
  dispose = render(() => createComponent(FavoriteChordFeedback, { progress, onRegistryChange: vi.fn(), onRepaired: vi.fn() }), document.body);
  const action = [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Connection options…");
  expect(action).toBeDefined(); action!.click(); for (let i = 0; i < 10; i++) await Promise.resolve();
  expect(handoff.query.mock.calls).toEqual([[{ ConnectionAttempt: { attempt: progress.result.connection_attempt } }]]);
  expect(handoff.connection?.initialAttempt).toBe(progress.result.connection_attempt); expect(handoff.connection?.deferOpen).toBe(true);
  expect(handoff.connection?.initialDraft).toMatchObject({ host: "original.invalid", remote_root: "/original" });
  expect(progress.result.intent).toBe("original-folder-intent");
});
