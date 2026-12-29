import { describe, expect, it } from "vitest";

import type { PaneSide } from "../generated/api";
import { createActivateAtResolvedPane } from "./toolbarPaneDispatch";

/**
 * Task 2.2 adversarial red/green test for "Concurrent pane action cannot
 * redirect a toolbar operation" (desktop-shell spec). `panel.drive_menu` is
 * the one toolbar command with an explicit `PaneArgs` target — the shape
 * `toolbarActivation.test.ts` cannot reach, since that file's pure factory
 * is generic over `id` and never inspects it. This calls
 * `createActivateAtResolvedPane`, the exact composition `main.tsx`'s
 * `activateShellCommand` uses, and asserts on the pane the mocked
 * `driveMenuFor` actually received — never on whether it was called — so a
 * wiring bug that re-reads "current" pane after the await instead of using
 * the one resolved at click time fails this test.
 */
describe("toolbar pane dispatch survives a concurrent pane-context change", () => {
  it("addresses panel.drive_menu to the pane resolved at click time, not whatever is active once the dispatch's own await settles", async () => {
    let activeSide: PaneSide = "right";
    const driveMenuCalls: PaneSide[] = [];

    const activate = createActivateAtResolvedPane({
      resolveActiveSide: () => activeSide,
      routeShellActivation: async () => undefined,
      driveMenuFor: async (calledPane) => {
        // A concurrent pane-context change (the user clicking the other
        // pane) lands here, mid-flight, before this dispatch resolves —
        // simulating core's own async round trip giving it the chance.
        activeSide = "left";
        await new Promise((resolve) => setTimeout(resolve, 0));
        driveMenuCalls.push(calledPane);
      },
      onDriveMenuFailed: () => {
        throw new Error("must not be called: this driveMenuFor never fails");
      },
    });

    await activate("panel.drive_menu");

    // The operation lands on "right" — the pane active when the toolbar was
    // clicked — even though "left" became active before the dispatch's own
    // await settled.
    expect(driveMenuCalls).toEqual(["right"]);
    // The concurrent change is real, not swallowed — it just does not
    // redirect the operation already in flight.
    expect(activeSide).toBe("left");
  });

  it("routes every other command id through the shared routeShellActivation path, not driveMenuFor", async () => {
    const routed: string[] = [];
    const activate = createActivateAtResolvedPane({
      resolveActiveSide: () => "left",
      routeShellActivation: async (routedId) => {
        routed.push(routedId);
      },
      driveMenuFor: async () => {
        throw new Error("must not be called for a non-drive_menu id");
      },
      onDriveMenuFailed: () => {
        throw new Error("must not be called: driveMenuFor never runs for this id");
      },
    });

    await activate("file.mkdir");

    expect(routed).toEqual(["file.mkdir"]);
  });
});

/**
 * Fix round 1 (group 02a review, "the shared dispatch path lost its error
 * containment"): `driveMenuFor` has no try/catch of its own (`main.tsx`),
 * and this composition is what every `activateShellCommand` caller shares —
 * fn-bar, palette, context menu, and the toolbar — not only the toolbar.
 * The palette in particular lists `panel.drive_menu` (`loadPaletteCommands`
 * applies no roster filter), so this exercises the exact path a *non-toolbar*
 * caller dispatches through, not a toolbar-only case.
 *
 * Asserts the surfaced message text itself, not that a mock was called —
 * a stub that swallows the error with `.catch(() => {})` would pass a
 * "was it called" assertion but leave the user with no message, which is
 * the failure this test exists to catch.
 */
describe("toolbar pane dispatch contains a panel.drive_menu failure", () => {
  it("surfaces a driveMenuFor rejection as a message instead of an unhandled rejection", async () => {
    const messages: string[] = [];
    const activate = createActivateAtResolvedPane({
      resolveActiveSide: () => "right",
      routeShellActivation: async () => undefined,
      driveMenuFor: async () => {
        throw new Error("locations overlay failed to open");
      },
      onDriveMenuFailed: (message) => messages.push(message),
    });

    // Must resolve, not reject — a caller that fires this with `void
    // activateShellCommand(id)` (three of its four call sites do) would
    // otherwise turn this into an unhandled promise rejection.
    await expect(activate("panel.drive_menu")).resolves.toBeUndefined();

    expect(messages).toEqual(["locations overlay failed to open"]);
  });
});
