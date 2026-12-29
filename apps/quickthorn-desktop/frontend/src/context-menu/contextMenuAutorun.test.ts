import { describe, expect, it } from "vitest";

import { contextMenuAutorunSucceeded } from "./contextMenuAutorun";

describe("context-menu acceptance verdict", () => {
  const target = "/fixture/quickthorn-context-menu-target.txt";

  it("requires a non-cursor target, cursor placement before action, and View on that target", () => {
    expect(
      contextMenuAutorunSucceeded({
        initialCursorPath: "/fixture/quickthorn-context-menu-initial.txt",
        targetPath: target,
        cursorBeforeAction: target,
        viewPathAfterAction: target,
      }),
    ).toBe(true);
  });

  it.each([
    {
      initialCursorPath: target,
      targetPath: target,
      cursorBeforeAction: target,
      viewPathAfterAction: target,
    },
    {
      initialCursorPath: "/fixture/initial.txt",
      targetPath: target,
      cursorBeforeAction: "/fixture/initial.txt",
      viewPathAfterAction: target,
    },
    {
      initialCursorPath: "/fixture/initial.txt",
      targetPath: target,
      cursorBeforeAction: target,
      viewPathAfterAction: "/fixture/initial.txt",
    },
  ])("rejects an incomplete production observation: %o", (observation) => {
    expect(contextMenuAutorunSucceeded(observation)).toBe(false);
  });
});
