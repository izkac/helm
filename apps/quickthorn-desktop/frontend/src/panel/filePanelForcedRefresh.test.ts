import { createRoot, createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { createFilePanelForcedRefreshEffect } from "./filePanelForcedRefresh";

vi.mock("solid-js", () =>
  // @ts-expect-error Solid publishes this browser runtime without a declaration for its export path.
  import("solid-js/dist/solid.js") as Promise<typeof import("solid-js")>);

const settleEffects = () => Promise.resolve();

describe("FilePanel forced window refresh", () => {
  it("ignores fresh snapshots with equal revision and total, then refreshes once per value change", async () => {
    const initial = { revision: 4, total: 12 };
    const changes = [
      { ...initial },
      { ...initial, revision: initial.revision + 1 },
      { ...initial, revision: initial.revision + 1, total: initial.total + 3 },
    ];
    const expectedRefreshes = changes.filter((snapshot, index) => {
      const previous = index === 0 ? initial : changes[index - 1]!;
      return snapshot.revision !== previous.revision || snapshot.total !== previous.total;
    });
    const refreshes: Array<{ revision: number; total: number }> = [];

    const fixture = createRoot((dispose) => {
      const [snapshot, setSnapshot] = createSignal(initial);
      createFilePanelForcedRefreshEffect(
        () => snapshot().revision,
        () => snapshot().total,
        () => refreshes.push({ revision: snapshot().revision, total: snapshot().total }),
      );
      return { dispose, setSnapshot };
    });

    await settleEffects();
    for (const snapshot of changes) {
      fixture.setSnapshot(snapshot);
      await settleEffects();
    }

    expect(refreshes).toEqual(expectedRefreshes);
    fixture.dispose();
  });
});
