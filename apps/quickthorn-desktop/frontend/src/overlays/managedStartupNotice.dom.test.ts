// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { ManagedLastReport } from "../generated/api";
import { ManagedStartupNotice } from "./ManagedStartupNotice";
import {
  dismissManagedStartupNotice,
  formatManagedStartupNotice,
  initialManagedStartupNoticeState,
  loadManagedStartupNotice,
} from "./managedStartupNoticeState";

function sampleReport(overrides: Partial<ManagedLastReport> = {}): ManagedLastReport {
  return {
    schema: "quickthorn.managed-last-report/v1",
    generatedAt: "2026-12-06T09:00:00Z",
    readyToQuarantineCount: 0,
    readyToQuarantineBytes: 0,
    quarantinedCount: 0,
    quarantinedBytes: 0,
    purgedCount: 0,
    purgedBytes: 0,
    openSessionsSkipped: [],
    lowFreeSpace: [],
    roots: [],
    issues: [],
    ...overrides,
  };
}

describe("ManagedStartupNotice", () => {
  it("stays quiet when nothing is ready and no disk space warning exists", () => {
    expect(formatManagedStartupNotice(null)).toBeNull();
    expect(formatManagedStartupNotice(sampleReport())).toBeNull();
  });

  it("formats ready-to-quarantine count, size, and low-free-space warnings", () => {
    const ready = formatManagedStartupNotice(
      sampleReport({
        readyToQuarantineCount: 3,
        readyToQuarantineBytes: 2 * 1024 ** 3,
      }),
    );
    expect(ready).toEqual({
      message: "3 folders ready to quarantine, 2.0 GB",
      hasWarning: false,
    });

    const combined = formatManagedStartupNotice(
      sampleReport({
        readyToQuarantineCount: 1,
        readyToQuarantineBytes: 512 * 1024 ** 2,
        lowFreeSpace: [
          {
            root: "scratch",
            path: "/tmp/scratch",
            freeBytes: 4 * 1024 ** 3,
            thresholdBytes: 10 * 1024 ** 3,
          },
        ],
      }),
    );
    expect(combined).toEqual({
      message: "1 folder ready to quarantine, 512.0 MB · Low disk space in scratch: 4.0 GB free",
      hasWarning: true,
    });
  });

  it("respects session dismissal and wires open/dismiss actions in DOM", () => {
    let state = initialManagedStartupNoticeState();
    state = loadManagedStartupNotice(
      state,
      sampleReport({
        readyToQuarantineCount: 2,
        readyToQuarantineBytes: 3 * 1024 ** 3,
      }),
    );
    expect(state.message).toBe("2 folders ready to quarantine, 3.0 GB");

    const dismissed = dismissManagedStartupNotice(state);
    expect(dismissed.message).toBeNull();
    expect(
      loadManagedStartupNotice(
        dismissed,
        sampleReport({ readyToQuarantineCount: 5, readyToQuarantineBytes: 1024 }),
      ).message,
    ).toBeNull();

    const host = document.createElement("div");
    document.body.appendChild(host);
    const onOpenManaged = vi.fn();
    const onDismiss = vi.fn();
    const dispose = render(
      () =>
        createComponent(ManagedStartupNotice, {
          message: state.message!,
          hasWarning: false,
          onOpenManaged,
          onDismiss,
        }),
      host,
    );
    try {
      const notice = host.querySelector('[data-testid="managed-startup-notice"]');
      expect(notice?.textContent).toContain("2 folders ready to quarantine, 3.0 GB");
      const buttons = Array.from(host.querySelectorAll("button"));
      buttons.find((b) => b.textContent?.includes("Managed folders"))?.click();
      buttons.find((b) => b.textContent?.includes("Dismiss"))?.click();
      expect(onOpenManaged).toHaveBeenCalledTimes(1);
      expect(onDismiss).toHaveBeenCalledTimes(1);
    } finally {
      dispose();
      host.remove();
    }
  });
});
