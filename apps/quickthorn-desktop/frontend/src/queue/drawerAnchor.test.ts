import { describe, expect, it } from "vitest";

import { resolveDrawerAnchor } from "./drawerAnchor";

describe("resolveDrawerAnchor — ordinary progress updates never move the anchor", () => {
  it("keeps the same anchor when the order is unchanged", () => {
    const result = resolveDrawerAnchor([1, 2, 3], [1, 2, 3], 2);
    expect(result).toEqual({ anchorJobId: 2, regrouped: false });
  });

  it("reports no regrouping when nothing is focused and order holds", () => {
    const result = resolveDrawerAnchor([1, 2, 3], [1, 2, 3], undefined);
    expect(result).toEqual({ anchorJobId: undefined, regrouped: false });
  });
});

describe("resolveDrawerAnchor — regrouping preserves focus by job id", () => {
  it("keeps the focused job's anchor even though its position moved", () => {
    // Job 2 (Paused) sorted ahead of job 1 (Queued) after job 1's neighbor
    // finished — same membership, different order.
    const result = resolveDrawerAnchor([1, 2, 3], [2, 1, 3], 1);
    expect(result).toEqual({ anchorJobId: 1, regrouped: true });
  });
});

describe("resolveDrawerAnchor — the focused job itself left the list", () => {
  it("falls back to the surviving neighbour that followed it", () => {
    // Job 2 completed and left Active; job 3 was its neighbour.
    const result = resolveDrawerAnchor([1, 2, 3], [1, 3], 2);
    expect(result).toEqual({ anchorJobId: 3, regrouped: true });
  });

  it("falls back to the surviving neighbour that preceded it when nothing follows", () => {
    const result = resolveDrawerAnchor([1, 2, 3], [1, 2], 3);
    expect(result).toEqual({ anchorJobId: 2, regrouped: true });
  });

  it("reaches past an also-vanished immediate neighbour to the next surviving one", () => {
    // Jobs 2 and 3 both completed in the same regroup; job 4 survives.
    const result = resolveDrawerAnchor([1, 2, 3, 4], [1, 4], 2);
    expect(result).toEqual({ anchorJobId: 4, regrouped: true });
  });

  it("falls back to the top of the new list when nothing from the old neighbourhood survives", () => {
    const result = resolveDrawerAnchor([1], [5, 6], 1);
    expect(result).toEqual({ anchorJobId: 5, regrouped: true });
  });

  it("resolves undefined when the new list is empty too", () => {
    const result = resolveDrawerAnchor([1], [], 1);
    expect(result).toEqual({ anchorJobId: undefined, regrouped: true });
  });
});

describe("resolveDrawerAnchor — a gesture spanning a moved row lands on a safe surviving control", () => {
  it("never returns a job id that is absent from the new order", () => {
    const result = resolveDrawerAnchor([10, 11, 12], [10, 12, 13], 11);
    expect(result.anchorJobId).not.toBe(11);
    expect([10, 12, 13, undefined]).toContain(result.anchorJobId);
  });
});
