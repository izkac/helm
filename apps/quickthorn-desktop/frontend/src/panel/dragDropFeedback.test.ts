import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { QUICKTHORN_DRAG_MIME, emptyDragState } from "./dragDrop";
import { createDragDropOrchestrator, type DragFeedback } from "./dragDropOrchestrator";

const request = {
  pane: "right" as const,
  tab: 2,
  types: [QUICKTHORN_DRAG_MIME],
  ctrlKey: false,
  shiftKey: false,
};

function feedbackHarness(failure = false) {
  let state = emptyDragState();
  const published: Array<DragFeedback | null> = [];
  const orchestrator = createDragDropOrchestrator({
    state: () => state,
    setState: (next) => { state = next; },
    transfer: async () => {
      if (failure) throw new Error("copy failed");
      return "executed";
    },
    refreshWorkspace: async () => ({}) as never,
    publishFeedback: (next) => published.push(next),
    onExecuted: () => undefined,
    onError: () => undefined,
  });
  orchestrator.start({ pane: "left", tab: 1, index: 3, generation: 5 });
  return { orchestrator, published };
}

describe("drag target feedback", () => {
  it("shows only valid feedback and clears on refusal, cancellation, and failure", async () => {
    const valid = feedbackHarness();
    expect(valid.orchestrator.over(request)).toEqual({ pane: "right", effect: "copy" });
    expect(valid.published.at(-1)).toEqual({ pane: "right", effect: "copy" });
    expect(valid.orchestrator.over({ ...request, pane: "left" })).toBeNull();
    expect(valid.published.at(-1)).toBeNull();

    const cancelled = feedbackHarness();
    cancelled.orchestrator.over({ ...request, shiftKey: true });
    cancelled.orchestrator.cancel();
    expect(cancelled.published.at(-1)).toBeNull();

    const failed = feedbackHarness(true);
    failed.orchestrator.over(request);
    expect(await failed.orchestrator.drop(request)).toBe("failed");
    expect(failed.published.at(-1)).toBeNull();
  });

  it("uses stable pane hooks and token-only, non-moving presentation", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

    expect(main).toContain("data-drag-target={String(isDragTarget())}");
    expect(main).toContain("data-drag-effect={isDragTarget() ? props.dragFeedback?.effect : undefined}");
    expect(main).toContain('data-testid={`pane-${props.pane.side}-drop-feedback`}');
    expect(main).toContain('{props.dragFeedback?.effect === "move" ? "Move" : "Copy"}');

    const rule = css.match(/\.pane__drop-feedback\s*\{([\s\S]*?)\}/)?.[1] ?? "";
    expect(rule).toContain("position: absolute");
    expect(rule).toContain("pointer-events: none");
    expect(rule).toMatch(/var\(--(?:surface|border|text|accent)/);
    expect(rule).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|oklch\(/i);
    expect(css).not.toMatch(/\.row[^\{]*\{[^}]*\b(?:transition|animation)\s*:/s);
  });
});
