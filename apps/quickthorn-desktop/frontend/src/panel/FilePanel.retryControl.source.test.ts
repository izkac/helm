import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel retry control wiring", () => {
  it("keeps the typed failure alert intact — Retry is additional, not a replacement", () => {
    expect(source).toContain('class="panel__error"');
    expect(source).toContain('role="alert"');
    expect(source).toContain('data-testid={`pane-${props.side}-listing-error`}');
  });

  it("renders Retry in both failed and cancelled states, reusing the exact refresh path", () => {
    const failedShow = source.indexOf('when={state().kind === "failed"}');
    const cancelledShow = source.indexOf('when={state().kind === "cancelled"}');
    expect(failedShow).toBeGreaterThanOrEqual(0);
    expect(cancelledShow).toBeGreaterThanOrEqual(0);
    expect(source.indexOf("paneRetryTestId(props.side)", failedShow)).toBeGreaterThan(failedShow);
    expect(source.indexOf("paneRetryTestId(props.side)", cancelledShow)).toBeGreaterThan(cancelledShow);
    const refreshCalls = source.match(/onClick=\{\(\) => void refreshCurrentPane\(\)\}/g) ?? [];
    expect(refreshCalls).toHaveLength(3);
  });

  it("does not gate Retry on 'slow' or 'stalled' — only a listing that has actually stopped offers it", () => {
    expect(source).not.toContain('state().kind === "slow" || state().kind === "cancelled"');
    expect(source).not.toContain('state().kind === "stalled" || state().kind === "cancelled"');
  });
});
