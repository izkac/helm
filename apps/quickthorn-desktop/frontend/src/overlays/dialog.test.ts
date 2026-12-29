import { describe, expect, it, vi } from "vitest";

import { closeShellDialog } from "./dialog";

describe("closeShellDialog", () => {
  it("invokes the dialog element's native close()", () => {
    const close = vi.fn();
    closeShellDialog({ close } as unknown as HTMLDialogElement);
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("no-ops when the dialog ref is missing", () => {
    expect(() => closeShellDialog(undefined)).not.toThrow();
    expect(() => closeShellDialog(null)).not.toThrow();
  });
});
